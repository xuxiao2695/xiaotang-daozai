using System;
using System.ComponentModel;
using System.Diagnostics;
using System.Drawing;
using System.Drawing.Drawing2D;
using System.Drawing.Imaging;
using System.Windows.Forms;

internal struct DesktopAttachment
{
    internal IntPtr Parent, IconWindow, WallpaperWindow;

    internal static DesktopAttachment Find()
    {
        IntPtr desktop = Native.FindWindow("Progman", null);
        if (desktop == IntPtr.Zero) return default(DesktopAttachment);
        IntPtr icons = Native.FindWindowEx(desktop, IntPtr.Zero, "SHELLDLL_DefView", null);
        bool raised = (Native.GetWindowLongPtr(desktop, -20).ToInt64() & 0x200000) != 0;
        if (raised && icons != IntPtr.Zero)
        {
            IntPtr worker = Native.FindWindowEx(desktop, IntPtr.Zero, "WorkerW", null);
            if (worker == IntPtr.Zero)
            {
                // 壁纸窗口就绪前使用备用画层，避免晚创建的壁纸盖住飘雪。
                Native.PostMessage(desktop, 0x052c, new IntPtr(13), new IntPtr(1));
                return default(DesktopAttachment);
            }
            if (Native.FindWindowEx(desktop, icons, "WorkerW", null) != worker) return default(DesktopAttachment);
            return new DesktopAttachment { Parent = desktop, IconWindow = icons, WallpaperWindow = worker };
        }

        IntPtr wallpaper = IntPtr.Zero;
        Native.EnumWindows((hwnd, unused) =>
        {
            if (Native.FindWindowEx(hwnd, IntPtr.Zero, "SHELLDLL_DefView", null) == IntPtr.Zero) return true;
            for (IntPtr worker = Native.FindWindowEx(IntPtr.Zero, hwnd, "WorkerW", null);
                worker != IntPtr.Zero; worker = Native.FindWindowEx(IntPtr.Zero, worker, "WorkerW", null))
            {
                if (!Native.IsWindowVisible(worker)) continue;
                wallpaper = worker;
                return false;
            }
            return true;
        }, IntPtr.Zero);
        return new DesktopAttachment { Parent = wallpaper };
    }

    internal bool TryGetPosition(Rectangle bounds, out Native.Point position)
    {
        position = new Native.Point(bounds.Left, bounds.Top);
        Native.Rect client;
        int cloaked;
        // 子窗口只能显示在桌面宿主的客户区内，可见样式无法发现裁剪。
        return Parent != IntPtr.Zero && Native.IsWindowVisible(Parent)
            && (Native.GetDwmFlag(Parent, 14, out cloaked, 4) != 0 || cloaked == 0)
            && Native.ScreenToClient(Parent, ref position) && Native.GetClientRect(Parent, out client)
            && position.X >= client.Left && position.Y >= client.Top
            && position.X + bounds.Width <= client.Right && position.Y + bounds.Height <= client.Bottom;
    }
}

internal sealed class LayerPixels : IDisposable
{
    internal Rectangle Bounds { get; private set; }
    internal readonly IntPtr Dc, Pixels;
    internal readonly Graphics Canvas;
    private readonly IntPtr dib, previous;
    private readonly Bitmap bitmap;

    internal LayerPixels(Rectangle bounds)
    {
        Bounds = bounds;
        try
        {
            Dc = Native.CreateCompatibleDC(IntPtr.Zero);
            if (Dc == IntPtr.Zero) throw new Win32Exception();
            var info = new Native.BitmapInfo
            {
                Size = 40, Width = bounds.Width, Height = -bounds.Height, Planes = 1, BitCount = 32
            };
            dib = Native.CreateDIBSection(Dc, ref info, 0, out Pixels, IntPtr.Zero, 0);
            if (dib == IntPtr.Zero) throw new Win32Exception();
            previous = Native.SelectObject(Dc, dib);
            if (previous == IntPtr.Zero || previous == new IntPtr(-1)) throw new Win32Exception();
            bitmap = new Bitmap(bounds.Width, bounds.Height, bounds.Width * 4, PixelFormat.Format32bppPArgb, Pixels);
            Canvas = Graphics.FromImage(bitmap);
            Canvas.SmoothingMode = SmoothingMode.AntiAlias;
            Canvas.TranslateTransform(-bounds.Left, -bounds.Top);
        }
        catch
        {
            Dispose();
            throw;
        }
    }

    internal void MoveTo(int x, int y)
    {
        if (Bounds.X == x && Bounds.Y == y) return;
        Canvas.TranslateTransform(Bounds.X - x, Bounds.Y - y);
        Bounds = new Rectangle(x, y, Bounds.Width, Bounds.Height);
    }

    internal bool Present(IntPtr window)
    {
        Canvas.Flush(FlushIntention.Sync);
        // 显式提交覆盖层的位置和大小，避免系统接受绘制却不显示窗沿积雪。
        var at = new Native.Point(Bounds.X, Bounds.Y);
        var size = new Native.Point(Bounds.Width, Bounds.Height);
        var origin = new Native.Point(0, 0);
        var alpha = new Native.Blend { Opacity = 255, Format = 1 };
        return Native.UpdateLayeredWindow(window, IntPtr.Zero, ref at, ref size, Dc, ref origin, 0, ref alpha, 2);
    }

    public void Dispose()
    {
        if (Canvas != null) Canvas.Dispose();
        if (bitmap != null) bitmap.Dispose();
        if (previous != IntPtr.Zero && previous != new IntPtr(-1)) Native.SelectObject(Dc, previous);
        if (dib != IntPtr.Zero) Native.DeleteObject(dib);
        if (Dc != IntPtr.Zero) Native.DeleteDC(Dc);
    }
}

internal sealed class DesktopSnowLayer : NativeWindow, IDisposable
{
    private readonly ScreenLayer layer;
    private Snowfall pending;
    private readonly DesktopAttachment desktop;
    private readonly Rectangle bounds, sceneryBounds;
    private readonly LayerPixels surface, scenery;
    private readonly DesktopDamage damage;
    private long nextScenery;
    private bool visible, painted;

    internal DesktopSnowLayer(DesktopAttachment desktop, ScreenLayer layer, Native.Point position)
    {
        this.layer = layer;
        this.desktop = desktop;
        bounds = layer.Bounds;
        sceneryBounds = Decorations.SceneryBounds(layer);

        CreateHandle(new CreateParams
        {
            Parent = desktop.Parent, Caption = "圣诞桌面飘雪层",
            X = position.X, Y = position.Y, Width = bounds.Width, Height = bounds.Height,
            Style = 0x40000000, ExStyle = 0x080800a0
        });
        try
        {
            // Explorer 的壁纸窗口可能接收逐像素透明提交却不显示，桌面子窗口使用色键。
            if (!Native.SetLayeredWindowAttributes(Handle, DesktopDamage.ColorKey, 255, 3)) throw new Win32Exception();
            surface = new LayerPixels(new Rectangle(bounds.X, bounds.Y, bounds.Width, Math.Min(512, bounds.Height)));
            scenery = new LayerPixels(sceneryBounds);
            damage = new DesktopDamage(bounds, sceneryBounds);
        }
        catch
        {
            Dispose();
            throw;
        }
    }

    internal bool Matches(DesktopAttachment other)
    {
        if (Handle == IntPtr.Zero || desktop.Parent != other.Parent
            || desktop.IconWindow != other.IconWindow || desktop.WallpaperWindow != other.WallpaperWindow) return false;
        Native.Rect area;
        if (!Native.GetWindowRect(Handle, out area) || area.Left != bounds.Left || area.Top != bounds.Top
            || area.Right != bounds.Right || area.Bottom != bounds.Bottom) return false;
        return !visible || other.WallpaperWindow == IntPtr.Zero
            || Native.FindWindowEx(other.Parent, Handle, "WorkerW", null) == other.WallpaperWindow;
    }

    internal bool TryDraw(Snowfall snow, bool interacting)
    {
        if (Handle == IntPtr.Zero || !Native.IsWindowVisible(visible ? Handle : desktop.Parent)) return false;
        long now = Stopwatch.GetTimestamp();
        if (interacting || !visible) DrawScenery(snow, now);
        bool showing = !visible;
        if (showing)
        {
            visible = Native.SetWindowPos(Handle, desktop.IconWindow, 0, 0, 0, 0, 0x253) && Native.IsWindowVisible(Handle);
            if (!visible || !Matches(desktop)) return false;
        }
        Native.Rect exposed;
        if (Native.GetUpdateRect(Handle, out exposed, false))
            damage.Mark(new Rectangle(bounds.X + exposed.Left, bounds.Y + exposed.Top,
                exposed.Right - exposed.Left, exposed.Bottom - exposed.Top), false);
        snow.MarkDesktopDamage(layer, damage);
        damage.Prepare();
        if ((showing || damage.HasChanges) && !Present(snow, showing)) return false;
        // 慢速变化的灯串和地面积雪在提交后准备，飘雪不用等这一轮绘制。
        if (now >= nextScenery) DrawScenery(snow, now);
        return true;
    }

    private void DrawScenery(Snowfall snow, long now)
    {
        scenery.Canvas.Clear(Color.Transparent);
        snow.DrawDesktopScenery(scenery.Canvas, layer);
        scenery.Canvas.Flush(FlushIntention.Sync);
        damage.Mark(sceneryBounds, false);
        nextScenery = now + Stopwatch.Frequency / 30;
    }

    private bool Present(Snowfall snow, bool showing)
    {
        IntPtr region = showing ? IntPtr.Zero : damage.CreatePaintRegion();
        if (!showing && region == IntPtr.Zero) return false;
        painted = false;
        bool invalidated = Native.InvalidateRgn(Handle, region, false);
        if (region != IntPtr.Zero) Native.DeleteObject(region);
        pending = snow;
        try { return invalidated && Native.UpdateWindow(Handle) && painted; }
        finally { pending = null; }
    }

    private bool PaintBands(IntPtr target, Native.Rect area)
    {
        if (area.Right <= area.Left || area.Bottom <= area.Top) return false;
        int height = surface.Bounds.Height;
        for (int top = area.Top / height * height; top < area.Bottom; top += height)
        {
            surface.MoveTo(bounds.X, bounds.Y + top);
            damage.Restore(surface, scenery);
            pending.DrawSnowflakes(surface.Canvas, layer, surface);
            pending.DrawDesktopFragments(surface.Canvas, layer, surface);
            surface.Canvas.Flush(FlushIntention.Sync);
            damage.ApplyColorKey(surface);
            // BeginPaint 的裁剪区只接收脏块。复用同一块像素内存前先完成本次复制。
            if (!Native.BitBlt(target, area.Left, top, area.Right - area.Left, Math.Min(height, area.Bottom - top),
                surface.Dc, area.Left, 0, 0x00cc0020) || !Native.GdiFlush()) return false;
        }
        return true;
    }

    protected override void WndProc(ref Message message)
    {
        if (message.Msg == 0xf && surface != null)
        {
            Native.PaintStruct paint;
            IntPtr target = Native.BeginPaint(Handle, out paint);
            if (target != IntPtr.Zero)
            {
                try
                {
                    if (pending != null) painted = PaintBands(target, paint.Area);
                    else damage.Mark(bounds, false);
                }
                finally { Native.EndPaint(Handle, ref paint); }
            }
            message.Result = IntPtr.Zero;
            return;
        }
        if (message.Msg == 0x84) { message.Result = new IntPtr(-1); return; }
        if (message.Msg == 0x21) { message.Result = new IntPtr(3); return; }
        if (message.Msg == 0x14) { message.Result = new IntPtr(1); return; }
        base.WndProc(ref message);
    }

    public void Dispose()
    {
        DestroyHandle();
        if (surface != null) surface.Dispose();
        if (scenery != null) scenery.Dispose();
    }
}
