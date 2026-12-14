using System;
using System.Collections.Generic;
using System.ComponentModel;
using System.Diagnostics;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.Runtime.InteropServices;
using System.Text;
using System.Windows.Forms;

internal struct WindowCover
{
    internal readonly IntPtr Handle;
    internal readonly Rectangle Bounds;

    internal WindowCover(IntPtr handle, Rectangle bounds) { Handle = handle; Bounds = bounds; }
}

internal sealed class DesktopWindows : IDisposable
{
    private readonly uint process = (uint)Process.GetCurrentProcess().Id;
    private readonly uint islandProcess;
    private readonly Dictionary<IntPtr, WindowRoof> known = new Dictionary<IntPtr, WindowRoof>();
    private readonly List<IntPtr> stale = new List<IntPtr>();
    private readonly List<IntPtr> minimized = new List<IntPtr>();
    private readonly Dictionary<IntPtr, uint> minimizeTimes = new Dictionary<IntPtr, uint>();
    private readonly HashSet<IntPtr> visited = new HashSet<IntPtr>();
    private enum WindowKind { Cover, Roof, Menu, FloatingMenu }
    private struct WindowSnapshot
    {
        internal Rectangle Bounds, Frame;
        internal WindowKind Kind;
        internal bool AnimateMinimize;
    }

    private readonly Dictionary<IntPtr, WindowSnapshot> snapshots = new Dictionary<IntPtr, WindowSnapshot>();
    private readonly HashSet<IntPtr> moved = new HashSet<IntPtr>();
    private readonly HashSet<IntPtr> sampledMoves = new HashSet<IntPtr>();
    private readonly List<IntPtr> order = new List<IntPtr>();
    private readonly List<WindowCover> above = new List<WindowCover>();
    private readonly HashSet<IntPtr> aboveHandles = new HashSet<IntPtr>();
    private readonly StringBuilder className = new StringBuilder(128);
    private readonly Native.WinEvent notification;
    private readonly IntPtr systemHook, objectsHook;
    private IntPtr moveWindow, foreground, switchHost;
    private bool dirty = true, pickerVisible;
    private double nextSample, switchUntil;
    internal readonly List<WindowRoof> Roofs = new List<WindowRoof>();
    internal readonly List<WindowRoof> CollapsingRoofs = new List<WindowRoof>();
    internal readonly List<Rectangle> Occluders = new List<Rectangle>();
    internal readonly List<Rectangle> MenuMasks = new List<Rectangle>();
    internal readonly List<WindowCover> FloatingMenus = new List<WindowCover>();
    internal WindowCover SwitchSurface { get; private set; }
    internal bool Switching { get { return sampleTime < switchUntil; } }
    internal bool Restacking { get { return Switching && !pickerVisible; } }
    internal bool Moving { get { return moveWindow != IntPtr.Zero || moveUntil > sampleTime; } }
    private double sampleTime, moveUntil;
    internal IEnumerable<WindowRoof> AllRoofs { get { return known.Values; } }

    /// <summary>前台窗口是否全屏覆盖了这块屏幕（看视频/玩游戏时自动隐藏）。</summary>
    internal bool IsFullscreen(ScreenLayer layer)
    {
        if (foreground == IntPtr.Zero || Switching) return false;
        string cls = ClassOf(foreground);
        if (cls == "Progman" || cls == "WorkerW" || cls == "Shell_TrayWnd" || IsSwitchHelper(cls)) return false;
        Native.Rect r;
        if (Native.GetDwmBounds(foreground, 9, out r, 16) != 0 && !Native.GetWindowRect(foreground, out r)) return false;
        return r.Left <= layer.Bounds.Left && r.Top <= layer.Bounds.Top
            && r.Right >= layer.Bounds.Right && r.Bottom >= layer.Bounds.Bottom;
    }

    internal DesktopWindows(uint islandProcess = 0)
    {
        this.islandProcess = islandProcess;
        notification = OnWindowEvent;
        systemHook = Native.SetWinEventHook(3, 0x20, IntPtr.Zero, notification, 0, 0, 2);
        objectsHook = Native.SetWinEventHook(0x8000, 0x8018, IntPtr.Zero, notification, 0, 0, 2);
    }

    private void OnWindowEvent(IntPtr hook, uint id, IntPtr window, int obj, int child, uint thread, uint time)
    {
        if (obj != 0 || child != 0) return;
        if (id == 0x800b)
        {
            // 子窗口的位置变化不影响顶层遮挡；新出现的顶层窗口由结构事件或定期复查发现。
            if (snapshots.ContainsKey(window)) moved.Add(window);
            return;
        }
        if (id == 0xA) moveWindow = window;
        if ((id == 0xB || id == 0x8001 || id == 0x8003) && window == moveWindow) moveWindow = IntPtr.Zero;
        if (id == 0x16 && known.ContainsKey(window)) minimizeTimes[window] = time;
        if (id == 0x17 || id == 0x8001) minimizeTimes.Remove(window);
        if (id == 0x14 || id == 0x15) switchUntil = Math.Max(switchUntil, sampleTime + .11);
        if (id == 3 || id == 0xA || id == 0xB || id == 0x20 || (id >= 0x14 && id <= 0x17)
            || (id >= 0x8000 && id <= 0x8004) || id == 0x8017 || id == 0x8018)
            dirty = true;
    }

    internal void Update(double now, float dt, List<ScreenLayer> layers, Snowfall snow)
    {
        uint windowTick = unchecked((uint)Environment.TickCount);
        sampleTime = now;
        UpdateSwitchSurface(now);
        if (moveWindow != IntPtr.Zero && !Native.IsWindow(moveWindow)) moveWindow = IntPtr.Zero;
        bool rescan = dirty || Restacking || now >= nextSample;
        // 个别应用自行移动窗口时没有位置事件，短时间继续跟踪已采样到位移的窗口。
        if (now < moveUntil) moved.UnionWith(sampledMoves);
        else sampledMoves.Clear();
        if (pickerVisible) dirty = true;
        else if (rescan || moveWindow != IntPtr.Zero || moved.Count != 0)
        {
            IntPtr hwnd = IntPtr.Zero;
            if (rescan)
            {
                snapshots.Clear();
                dirty = false;
                nextSample = now + .13;
                visited.Clear();
                order.Clear();
                hwnd = Native.GetTopWindow(IntPtr.Zero);
                while (hwnd != IntPtr.Zero && visited.Count < 1024 && visited.Add(hwnd))
                {
                    order.Add(hwnd);
                    hwnd = Native.GetWindow(hwnd, 2);
                }
                // Z 序在枚举过程中发生变化时，重新取一份完整的系统窗口列表。
                if (hwnd != IntPtr.Zero)
                {
                    order.Clear();
                    Native.EnumWindows((handle, data) => { order.Add(handle); return true; }, IntPtr.Zero);
                    dirty = true;
                }
            }
            if (moveWindow != IntPtr.Zero) moved.Add(moveWindow);
            if (hwnd == IntPtr.Zero || order.Count > 0)
            {
                Roofs.Clear();
                Occluders.Clear();
                MenuMasks.Clear();
                FloatingMenus.Clear();
                above.Clear();
                aboveHandles.Clear();
                // 拖动时沿用最近一次 Z 序，只向系统查询位置发生变化的窗口。
                foreach (var handle in order)
                {
                    WindowSnapshot snapshot;
                    if (rescan || moved.Contains(handle))
                    {
                        if (!ReadWindow(handle, out snapshot))
                        {
                            snapshots.Remove(handle);
                            continue;
                        }
                        snapshots[handle] = snapshot;
                    }
                    else if (!snapshots.TryGetValue(handle, out snapshot)) continue;
                    Inspect(handle, snapshot, now, layers, snow);
                }
                stale.Clear();
                minimized.Clear();
                foreach (var entry in known)
                {
                    if (entry.Value.LastSeen == now || (!rescan && !moved.Contains(entry.Key))) continue;
                    bool closed = !Native.IsWindow(entry.Key);
                    if (!closed && Native.IsIconic(entry.Key) && !entry.Value.Dumped)
                    {
                        minimized.Add(entry.Key);
                        continue;
                    }
                    entry.Value.Hide(now);
                    if (closed && entry.Value.HiddenFor(now) >= .22) stale.Add(entry.Key);
                }
                // 同时最小化许多窗口时，不叠加多道落雪。
                foreach (var key in minimized)
                {
                    var roof = known[key];
                    int animations;
                    if (Native.SystemParametersInfo(0x1042, 0, out animations, 0) && animations == 0)
                        roof.AnimateMinimize = false;
                    uint time;
                    double start = now;
                    if (minimizeTimes.TryGetValue(key, out time))
                    {
                        uint elapsed = unchecked(windowTick - time);
                        if (elapsed <= 110) start -= elapsed * .001;
                        minimizeTimes.Remove(key);
                    }
                    if (minimized.Count <= 3 && roof.BeginMinimize(start, snow)) moveUntil = now + .25;
                    else roof.Snow.Clear();
                    roof.Dumped = true;
                    roof.Hide(now);
                }
                foreach (var key in stale)
                {
                    if (stale.Count <= 3 && !known[key].Dumped) known[key].Dump(snow);
                    minimizeTimes.Remove(key);
                    known.Remove(key);
                }
            }
            moved.Clear();
        }
        CollapsingRoofs.Clear();
        foreach (var roof in known.Values)
        {
            roof.Advance(now, dt, snow);
            if (roof.IsCollapsing) CollapsingRoofs.Add(roof);
        }
    }

    private string ClassOf(IntPtr hwnd)
    {
        className.Clear();
        Native.GetClassName(hwnd, className, className.Capacity);
        return className.ToString();
    }

    private static bool IsSwitchHost(string name)
    {
        return name == "#32771" || name == "MultitaskingViewFrame" || name == "TaskSwitcherWnd"
            || name == "XamlExplorerHostIslandWindow" || name == "XamlExplorerHostIslandWindow_WASDK";
    }

    private static bool IsSwitchHelper(string name)
    {
        return IsSwitchHost(name) || name == "ForegroundStaging" || name == "ThumbnailDeviceHelperWnd";
    }

    private void UpdateSwitchSurface(double now)
    {
        IntPtr current = Native.GetForegroundWindow();
        if (current != foreground) dirty = true;
        foreground = current;
        string name = foreground == IntPtr.Zero ? "" : ClassOf(foreground);
        if (IsSwitchHost(name)) switchHost = foreground;
        else if (!Switching) switchHost = IntPtr.Zero;

        SwitchSurface = default(WindowCover);
        Native.Rect bounds;
        int cloak;
        if (switchHost != IntPtr.Zero && Native.IsWindowVisible(switchHost)
            && (Native.GetDwmFlag(switchHost, 14, out cloak, 4) != 0 || cloak == 0)
            && Native.GetDwmBounds(switchHost, 9, out bounds, 16) == 0
            && bounds.Right > bounds.Left && bounds.Bottom > bounds.Top)
        {
            SwitchSurface = new WindowCover(switchHost,
                Rectangle.FromLTRB(bounds.Left, bounds.Top, bounds.Right, bounds.Bottom));
        }
        pickerVisible = foreground != IntPtr.Zero && foreground == SwitchSurface.Handle;
        if (pickerVisible) switchUntil = now + .11;
    }

    private bool ReadWindow(IntPtr hwnd, out WindowSnapshot snapshot)
    {
        snapshot = new WindowSnapshot();
        if (!Native.IsWindowVisible(hwnd) || Native.IsIconic(hwnd)) return false;
        uint owner;
        Native.GetWindowThreadProcessId(hwnd, out owner);
        if (owner == process) return false;
        int cloak;
        if (Native.GetDwmFlag(hwnd, 14, out cloak, 4) == 0 && cloak != 0) return false;
        Native.Rect rect;
        if (Native.GetDwmBounds(hwnd, 9, out rect, 16) != 0 && !Native.GetWindowRect(hwnd, out rect)) return false;
        Rectangle bounds = Rectangle.FromLTRB(rect.Left, rect.Top, rect.Right, rect.Bottom);
        if (bounds.Width < 8 || bounds.Height < 8) return false;

        snapshot.Bounds = bounds;
        string name = ClassOf(hwnd);
        if (name == "Progman" || name == "WorkerW" || IsSwitchHelper(name)) return false;
        long style = Native.GetWindowLongPtr(hwnd, -20).ToInt64();
        const long layered = 0x00080000L, transparent = 0x20L, toolAndNoActivate = 0x08000080L;
        if (name == "#32768" || name == "Xaml_WindowedPopupClass"
            || name.IndexOf("PopupWindow", StringComparison.OrdinalIgnoreCase) >= 0
            || name.EndsWith("QWindowPopupSaveBits", StringComparison.Ordinal))
        {
            bool taskbarMenu = name == "Xaml_WindowedPopupClass" && HasTaskbarOwner(hwnd);
            snapshot.Kind = (style & 8) != 0 || taskbarMenu ? WindowKind.FloatingMenu : WindowKind.Menu;
            return true;
        }
        if ((style & layered) != 0 && ((style & transparent) != 0 || (style & toolAndNoActivate) == toolAndNoActivate))
            return false;
        if (owner != islandProcess && (style & 0x08000080L) == 0 && bounds.Width >= 100 && bounds.Height >= 60
            && name != "Shell_TrayWnd" && name != "Shell_SecondaryTrayWnd" && name != "#32768")
        {
            snapshot.Kind = WindowKind.Roof;
            snapshot.AnimateMinimize = (Native.GetWindowLongPtr(hwnd, -16).ToInt64() & 0x00c40000L) != 0;
            Native.Rect outer;
            if (Native.GetWindowRect(hwnd, out outer))
                snapshot.Frame = Rectangle.FromLTRB(outer.Left, outer.Top, outer.Right, outer.Bottom);
        }
        return true;
    }

    private void Inspect(IntPtr hwnd, WindowSnapshot snapshot, double now, List<ScreenLayer> layers, Snowfall snow)
    {
        Rectangle bounds = snapshot.Bounds;
        if (snapshot.Kind == WindowKind.FloatingMenu || snapshot.Kind == WindowKind.Menu)
        {
            if (snapshot.Kind == WindowKind.FloatingMenu) FloatingMenus.Add(new WindowCover(hwnd, bounds));
            else MenuMasks.Add(bounds);
            return;
        }
        if (snapshot.Kind == WindowKind.Roof)
        {
            ScreenLayer monitor = null;
            int overlap = 0;
            foreach (var layer in layers)
            {
                var intersection = Rectangle.Intersect(bounds, layer.Bounds);
                int area = intersection.Width * intersection.Height;
                if (area > overlap) { monitor = layer; overlap = area; }
            }
            if (monitor != null)
            {
                WindowRoof roof;
                if (!known.TryGetValue(hwnd, out roof))
                {
                    known.Add(hwnd, roof = new WindowRoof(bounds, monitor.Scale, now, hwnd));
                    roof.RevealAfter(now);
                }
                if (!snapshot.Frame.IsEmpty)
                {
                    if (hwnd == moveWindow) bounds = roof.FollowFrame(bounds, snapshot.Frame);
                    else roof.RememberFrame(bounds, snapshot.Frame);
                }
                roof.Exposed = bounds.Top > monitor.Bounds.Top + 2 * monitor.Scale && bounds.Top < monitor.WorkArea.Bottom;
                roof.AnimateMinimize = snapshot.AnimateMinimize;
                var work = monitor.WorkArea;
                roof.MinimizeFloor = work.Bottom;
                roof.SetCovers(above, aboveHandles, WindowRoof.SnowStrip(bounds, monitor.Scale), now);
                if (roof.Move(bounds, monitor.Scale, now, snow))
                {
                    moveUntil = now + .15;
                    if (hwnd != moveWindow) sampledMoves.Add(hwnd);
                }
                Roofs.Add(roof);
            }
        }
        Occluders.Add(bounds);
        above.Add(new WindowCover(hwnd, bounds));
        aboveHandles.Add(hwnd);
    }

    private bool HasTaskbarOwner(IntPtr hwnd)
    {
        IntPtr owner = Native.GetWindow(hwnd, 4);
        if (owner == IntPtr.Zero) return false;
        var name = ClassOf(owner);
        return name == "Shell_TrayWnd" || name == "Shell_SecondaryTrayWnd";
    }

    public void Dispose()
    {
        if (systemHook != IntPtr.Zero) Native.UnhookWinEvent(systemHook);
        if (objectsHook != IntPtr.Zero) Native.UnhookWinEvent(objectsHook);
    }
}

internal sealed class ScreenLayer : NativeWindow, IDisposable
{
    internal Rectangle Bounds { get; private set; }
    internal Rectangle WorkArea { get; private set; }
    internal readonly float Scale;
    internal readonly SnowBank Floor;
    internal readonly bool Primary;
    internal float SpawnCredit;
    private readonly string device;
    private LayerPixels surface;
    private double shrinkAfter;
    private DesktopAttachment desktop;
    private DesktopSnowLayer desktopSnow;
    private bool visible;
    private bool stableFullscreen;
    private IntPtr menuAbove;
    private double fullscreenUntil;
    private double lastWindowDraw;
    private int refreshRate, highRateDivisor = 1;
    private FrameCadence cadence;

    internal ScreenLayer(Screen screen, float groundSnowDepth)
    {
        Bounds = screen.Bounds;
        WorkArea = screen.WorkingArea;
        device = screen.DeviceName;
        Primary = screen.Primary;
        CreateHandle(new CreateParams
        {
            Caption = "圣诞桌面覆盖层",
            X = Bounds.X, Y = Bounds.Y, Width = Bounds.Width, Height = Bounds.Height,
            Style = unchecked((int)0x80000000),
            ExStyle = 0x080800a8
        });
        Scale = Math.Max(1, Native.GetDpiForWindow(Handle)) / 96f;
        if (Scale < .5f) Scale = 1f;
        RefreshDisplayRate();
        Floor = new SnowBank(WorkArea.Width, Scale, false, groundSnowDepth, 0);
    }

    internal bool Matches(Screen screen)
    {
        return screen.DeviceName == device && screen.Bounds == Bounds && screen.WorkingArea == WorkArea;
    }

    internal void RefreshDisplayRate()
    {
        var mode = new Native.DisplayMode { Size = 220 };
        if (Native.EnumDisplaySettings(device, -1, ref mode) && mode.Frequency > 1 && mode.Frequency <= 1000)
            refreshRate = mode.Frequency;
        else if (refreshRate == 0) refreshRate = 60;
    }

    internal long FrameDeadline(long now, bool highRate, double averageWork)
    {
        int lowRateDivisor = (int)Math.Ceiling(refreshRate / 30d);
        if (!highRate) return cadence.Deadline(now, refreshRate / (double)lowRateDivisor);

        // 帧耗时接近刷新周期时留出余量，负载明显回落再升帧。
        double load = averageWork * refreshRate / Stopwatch.Frequency;
        highRateDivisor = Math.Min(highRateDivisor, lowRateDivisor);
        if (load > .92 * highRateDivisor)
            highRateDivisor = Math.Min(lowRateDivisor, (int)Math.Ceiling(load / .9));
        else if (highRateDivisor > 1 && load < .68 * (highRateDivisor - 1))
            highRateDivisor = Math.Max(1, (int)Math.Ceiling(load / .68));
        return cadence.Deadline(now, refreshRate / (double)highRateDivisor);
    }

    internal void CompleteFrame(long now) { cadence.Advance(now); }

    internal void UpdateDesktop(DesktopAttachment attachment)
    {
        desktop = attachment;
        if (desktopSnow == null) return;
        Native.Point position;
        if (desktop.TryGetPosition(Bounds, out position) && desktopSnow.Matches(desktop)) return;
        desktopSnow.Dispose();
        desktopSnow = null;
    }

    internal void Draw(Snowfall snow, DesktopWindows windows, bool fastWindowLayer, double now, bool interacting = false)
    {
        // 仅在屏幕实际显示落雪时挂载。失败时沿用覆盖层，下一次桌面检查后再尝试。
        if (desktopSnow == null && desktop.Parent != IntPtr.Zero)
        {
            Native.Point position;
            if (desktop.TryGetPosition(Bounds, out position))
            {
                try { desktopSnow = new DesktopSnowLayer(desktop, this, position); }
                catch (Win32Exception) { }
            }
            if (desktopSnow == null) desktop = default(DesktopAttachment);
        }
        if (desktopSnow != null && !desktopSnow.TryDraw(snow, interacting))
        {
            desktopSnow.Dispose();
            desktopSnow = null;
            desktop = default(DesktopAttachment);
        }
        // 桌面层挂载失败时，在覆盖层绘制飘雪，并沿窗口边界裁剪。
        bool includeDesktop = desktopSnow == null;
        Rectangle area = includeDesktop ? Bounds : snow.WindowBounds(this, windows.Roofs, windows.CollapsingRoofs);
        if (area.IsEmpty)
        {
            HideWindowLayer();
            return;
        }
        // 静止窗沿的积雪变化缓慢，桌面飘雪和移动中的窗沿按屏幕节奏刷新。
        if (visible && !includeDesktop && !fastWindowLayer && now - lastWindowDraw < .030) return;
        lastWindowDraw = now;
        IntPtr menu = IntPtr.Zero;
        foreach (var popup in windows.FloatingMenus)
            if (popup.Bounds.IntersectsWith(Bounds)) menu = popup.Handle;
        if (windows.SwitchSurface.Bounds.IntersectsWith(Bounds)) menu = windows.SwitchSurface.Handle;
        if (visible) PlaceBelowMenu(menu);
        PrepareSurface(area, now);
        surface.Canvas.Clear(Color.Transparent);
        snow.Draw(surface.Canvas, this, windows.Roofs, windows.Occluders, windows.MenuMasks, windows.CollapsingRoofs, includeDesktop, surface);
        if (!surface.Present(Handle)) return;
        if (!visible || !Native.IsWindowVisible(Handle))
        {
            Native.ShowWindow(Handle, 4);
            visible = true;
            PlaceBelowMenu(menu);
        }
    }

    private void PrepareSurface(Rectangle area, double now)
    {
        // 按档扩容，拖动时只平移画布。雪块散去后，持续空闲的空间再收回。
        int width = Math.Min(Bounds.Width, (area.Width + 127) / 128 * 128);
        int height = Math.Min(Bounds.Height, (area.Height + 127) / 128 * 128);
        if (surface != null)
        {
            var old = surface.Bounds;
            if (width * height > old.Width * old.Height / 2) shrinkAfter = now + 1;
            if (now < shrinkAfter)
            {
                width = Math.Max(width, old.Width);
                height = Math.Max(height, old.Height);
            }
        }
        int x = Math.Min(area.Left, Bounds.Right - width);
        int y = Math.Min(area.Top, Bounds.Bottom - height);
        if (surface != null && surface.Bounds.Width == width && surface.Bounds.Height == height)
        {
            surface.MoveTo(x, y);
            return;
        }
        if (surface != null) surface.Dispose();
        surface = new LayerPixels(new Rectangle(x, y, width, height));
        shrinkAfter = now + 1;
    }

    private void PlaceBelowMenu(IntPtr menu)
    {
        if (menu == menuAbove) return;
        // Windows 11 的任务栏菜单在普通 Z 序里，也让系统原样合成菜单与雪层。
        if (menu != IntPtr.Zero)
        {
            if (!IsAlreadyBelow(menu)) Native.SetWindowPos(Handle, menu, 0, 0, 0, 0, 0x213);
        }
        else if ((Native.GetWindowLongPtr(Handle, -20).ToInt64() & 8) == 0)
            Native.SetWindowPos(Handle, new IntPtr(-1), 0, 0, 0, 0, 0x213);
        menuAbove = menu;
    }

    private bool IsAlreadyBelow(IntPtr window)
    {
        IntPtr above = Native.GetWindow(Handle, 3);
        for (int i = 0; above != IntPtr.Zero && i < 1024; i++, above = Native.GetWindow(above, 3))
            if (above == window) return true;
        return false;
    }

    internal bool HideForFullscreen(bool fullscreen, bool switching, double now)
    {
        if (switching)
        {
            if (stableFullscreen || now < fullscreenUntil) fullscreenUntil = now + .15;
        }
        else
        {
            stableFullscreen = fullscreen;
            if (fullscreen) fullscreenUntil = now + .15;
        }
        return now < fullscreenUntil;
    }

    internal void Hide()
    {
        if (desktopSnow != null)
        {
            desktopSnow.Dispose();
            desktopSnow = null;
        }
        HideWindowLayer();
    }

    private void HideWindowLayer()
    {
        if (visible) Native.ShowWindow(Handle, 0);
        visible = false;
        if (surface != null)
        {
            surface.Dispose();
            surface = null;
        }
    }

    protected override void WndProc(ref Message message)
    {
        if (message.Msg == 0x84) { message.Result = new IntPtr(-1); return; }
        if (message.Msg == 0x21) { message.Result = new IntPtr(3); return; }
        base.WndProc(ref message);
    }

    public void Dispose()
    {
        if (desktopSnow != null) desktopSnow.Dispose();
        if (surface != null) surface.Dispose();
        DestroyHandle();
    }
}

internal static class Native
{
    [StructLayout(LayoutKind.Sequential)]
    internal struct Rect { internal int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)]
    internal struct Point
    {
        internal int X, Y;
        internal Point(int x, int y) { X = x; Y = y; }
    }
    [StructLayout(LayoutKind.Sequential)]
    internal struct Blend { internal byte Operation, Flags, Opacity, Format; }
    [StructLayout(LayoutKind.Sequential)]
    internal unsafe struct PaintStruct
    {
        internal IntPtr Dc;
        internal int Erase;
        internal Rect Area;
        internal int Restore, Update;
        private fixed byte reserved[32];
    }
    // DEVMODEW 的显示设置只读取结构大小和当前刷新率。
    [StructLayout(LayoutKind.Explicit, Size = 220)]
    internal struct DisplayMode
    {
        [FieldOffset(68)] internal ushort Size;
        [FieldOffset(184)] internal int Frequency;
    }
    [StructLayout(LayoutKind.Sequential)]
    internal struct BitmapInfo
    {
        internal int Size, Width, Height;
        internal short Planes, BitCount;
        internal int Compression, ImageSize, XResolution, YResolution, Colors, Important, Palette;
    }

    internal delegate void WinEvent(IntPtr hook, uint id, IntPtr window, int obj, int child, uint thread, uint time);
    internal delegate bool WindowEnumeration(IntPtr window, IntPtr data);
    [DllImport("user32.dll")] internal static extern bool EnumWindows(WindowEnumeration callback, IntPtr data);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] internal static extern IntPtr FindWindow(string name, string caption);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] internal static extern IntPtr FindWindowEx(IntPtr parent, IntPtr after, string name, string caption);
    [DllImport("user32.dll")] internal static extern bool PostMessage(IntPtr hwnd, uint message, IntPtr wParam, IntPtr lParam);
    [DllImport("user32.dll", EntryPoint = "EnumDisplaySettingsW", CharSet = CharSet.Unicode)]
    internal static extern bool EnumDisplaySettings(string device, int mode, ref DisplayMode settings);
    [DllImport("user32.dll", SetLastError = true)] internal static extern bool ScreenToClient(IntPtr window, ref Point position);
    [DllImport("user32.dll")] internal static extern bool GetClientRect(IntPtr window, out Rect rect);
    [DllImport("user32.dll", SetLastError = true)] internal static extern bool SetLayeredWindowAttributes(IntPtr window, uint key, byte alpha, uint flags);
    [DllImport("user32.dll")] internal static extern bool InvalidateRgn(IntPtr window, IntPtr region, bool erase);
    [DllImport("user32.dll")] internal static extern bool GetUpdateRect(IntPtr window, out Rect area, bool erase);
    [DllImport("user32.dll")] internal static extern IntPtr BeginPaint(IntPtr window, out PaintStruct paint);
    [DllImport("user32.dll")] internal static extern bool EndPaint(IntPtr window, ref PaintStruct paint);
    [DllImport("user32.dll")] internal static extern bool UpdateWindow(IntPtr window);
    [DllImport("gdi32.dll")] internal static extern IntPtr ExtCreateRegion(IntPtr transform, uint bytes, IntPtr region);
    [DllImport("gdi32.dll")] internal static extern bool BitBlt(IntPtr dest, int dx, int dy, int width, int height,
        IntPtr source, int sx, int sy, uint operation);
    [DllImport("gdi32.dll")] internal static extern bool GdiFlush();
    [DllImport("user32.dll")] internal static extern IntPtr SetWinEventHook(uint min, uint max, IntPtr module, WinEvent callback, uint process, uint thread, uint flags);
    [DllImport("user32.dll")] internal static extern bool UnhookWinEvent(IntPtr hook);
    [DllImport("user32.dll")] internal static extern IntPtr GetTopWindow(IntPtr window);
    [DllImport("user32.dll")] internal static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] internal static extern IntPtr GetWindow(IntPtr window, uint command);
    [DllImport("user32.dll")] internal static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll")] internal static extern bool IsWindow(IntPtr window);
    [DllImport("user32.dll")] internal static extern bool IsIconic(IntPtr window);
    [DllImport("user32.dll")] internal static extern uint GetWindowThreadProcessId(IntPtr window, out uint process);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] internal static extern int GetClassName(IntPtr window, StringBuilder text, int length);
    [DllImport("user32.dll", EntryPoint = "GetWindowLongPtrW")] internal static extern IntPtr GetWindowLongPtr(IntPtr window, int index);
    [DllImport("user32.dll")] internal static extern bool GetWindowRect(IntPtr window, out Rect rect);
    [DllImport("user32.dll")] internal static extern uint GetDpiForWindow(IntPtr window);
    [DllImport("user32.dll")] internal static extern bool ShowWindow(IntPtr window, int how);
    [DllImport("user32.dll")] internal static extern bool SetWindowPos(IntPtr window, IntPtr after, int x, int y, int w, int h, uint flags);
    [DllImport("user32.dll", EntryPoint = "SystemParametersInfoW")]
    internal static extern bool SystemParametersInfo(uint action, uint parameter, out int value, uint flags);
    [DllImport("user32.dll")] internal static extern bool DestroyIcon(IntPtr icon);
    [DllImport("dwmapi.dll", EntryPoint = "DwmGetWindowAttribute")] internal static extern int GetDwmBounds(IntPtr window, int flag, out Rect rect, int bytes);
    [DllImport("dwmapi.dll", EntryPoint = "DwmGetWindowAttribute")] internal static extern int GetDwmFlag(IntPtr window, int flag, out int value, int bytes);
    [DllImport("gdi32.dll", SetLastError = true)] internal static extern IntPtr CreateCompatibleDC(IntPtr dc);
    [DllImport("gdi32.dll", SetLastError = true)] internal static extern IntPtr CreateDIBSection(IntPtr dc, ref BitmapInfo info, uint use, out IntPtr bits, IntPtr section, uint offset);
    [DllImport("gdi32.dll", SetLastError = true)] internal static extern IntPtr SelectObject(IntPtr dc, IntPtr handle);
    [DllImport("gdi32.dll")] internal static extern bool DeleteObject(IntPtr handle);
    [DllImport("gdi32.dll")] internal static extern bool DeleteDC(IntPtr dc);
    [DllImport("user32.dll", SetLastError = true)]
    internal static extern bool UpdateLayeredWindow(IntPtr window, IntPtr destination, ref Point at, ref Point size,
        IntPtr source, ref Point origin, uint key, ref Blend blend, uint flags);
}
