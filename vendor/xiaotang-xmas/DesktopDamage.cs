using System;
using System.Collections.Generic;
using System.Drawing;

internal sealed class DesktopDamage
{
    internal const int ColorKey = 0x00ff00ff;
    private const int TileWidth = 16, TileHeight = 8;
    private readonly Rectangle bounds, scenery;
    private readonly int columns, rows;
    private readonly byte[] tiles;
    private readonly int[] blankRow;
    private int[] regionData;
    private readonly List<Rectangle> spans = new List<Rectangle>();

    internal DesktopDamage(Rectangle bounds, Rectangle scenery)
    {
        this.bounds = bounds;
        this.scenery = scenery;
        columns = (bounds.Width + TileWidth - 1) / TileWidth;
        rows = (bounds.Height + TileHeight - 1) / TileHeight;
        tiles = new byte[columns * rows];
        blankRow = new int[bounds.Width];
        Mark(bounds, false);
    }

    internal void Mark(Rectangle area, bool animated = true)
    {
        area = Rectangle.Intersect(area, bounds);
        if (area.Width <= 0 || area.Height <= 0) return;
        int left = (area.Left - bounds.Left) / TileWidth, right = (area.Right - 1 - bounds.Left) / TileWidth;
        int top = (area.Top - bounds.Top) / TileHeight, bottom = (area.Bottom - 1 - bounds.Top) / TileHeight;
        // 当前帧的粒子在下一帧也要擦除，底图重绘只影响当前帧。
        byte flag = animated ? (byte)2 : (byte)1;
        for (int y = top; y <= bottom; y++)
            for (int x = left; x <= right; x++) tiles[y * columns + x] |= flag;
    }

    internal void Prepare()
    {
        spans.Clear();
        for (int row = 0; row < rows; row++)
        {
            int top = row * TileHeight, bottom = Math.Min(bounds.Height, top + TileHeight);
            int index = row * columns;
            for (int col = 0; col < columns;)
            {
                if (tiles[index + col] == 0) { col++; continue; }
                int left = col * TileWidth;
                do { tiles[index + col] >>= 1; col++; }
                while (col < columns && tiles[index + col] != 0);
                int right = Math.Min(bounds.Width, col * TileWidth);
                spans.Add(Rectangle.FromLTRB(left, top, right, bottom));
            }
        }
    }

    internal unsafe void Restore(LayerPixels surface, LayerPixels background)
    {
        int width = bounds.Width, offset = surface.Bounds.Top - bounds.Top;
        int* target = (int*)surface.Pixels.ToPointer(), source = (int*)background.Pixels.ToPointer();
        int sceneTop = scenery.Top - bounds.Top, sceneBottom = scenery.Bottom - bounds.Top;
        fixed (int* blank = blankRow)
        {
            foreach (var span in spans)
            {
                if (span.Top >= offset + surface.Bounds.Height) break;
                if (span.Bottom <= offset) continue;
                int bytes = span.Width * sizeof(int);
                int bottom = Math.Min(span.Bottom, offset + surface.Bounds.Height);
                for (int y = Math.Max(span.Top, offset); y < bottom; y++)
                {
                    int* rowSource = y >= sceneTop && y < sceneBottom ? source + (y - sceneTop) * width + span.Left : blank;
                    Buffer.MemoryCopy(rowSource, target + (y - offset) * width + span.Left, bytes, bytes);
                }
            }
        }
    }

    internal unsafe void ApplyColorKey(LayerPixels surface)
    {
        const ulong emptyPair = ((ulong)ColorKey << 32) | ColorKey;
        const ulong solid = 0xfc000000fc000000UL, rgb = 0x00ffffff00ffffffUL;
        int* pixels = (int*)surface.Pixels.ToPointer();
        int offset = surface.Bounds.Top - bounds.Top;
        foreach (var span in spans)
        {
            if (span.Top >= offset + surface.Bounds.Height) break;
            if (span.Bottom <= offset) continue;
            int bottom = Math.Min(span.Bottom, offset + surface.Bounds.Height);
            for (int y = Math.Max(span.Top, offset); y < bottom; y++)
            {
                int* pixel = pixels + (y - offset) * bounds.Width + span.Left;
                int i = 0;
                for (; i + 3 < span.Width; i += 4)
                {
                    ulong* pair = (ulong*)(pixel + i);
                    if ((pair[0] | pair[1]) == 0) { pair[0] = emptyPair; pair[1] = emptyPair; }
                    else if ((pair[0] & pair[1] & solid) == solid) { pair[0] &= rgb; pair[1] &= rgb; }
                    else
                    {
                        pixel[i] = ToColorKey(pixel[i]);
                        pixel[i + 1] = ToColorKey(pixel[i + 1]);
                        pixel[i + 2] = ToColorKey(pixel[i + 2]);
                        pixel[i + 3] = ToColorKey(pixel[i + 3]);
                    }
                }
                for (; i < span.Width; i++) pixel[i] = ToColorKey(pixel[i]);
            }
        }
    }

    private static int ToColorKey(int color)
    {
        int alpha = (int)((uint)color >> 24);
        if (alpha < 48) return ColorKey;
        if (alpha == 255) return color;
        return (color & 0xffffff) + ((255 - alpha) * 72 / 255) * 0x010101;
    }

    internal bool HasChanges { get { return spans.Count != 0; } }

    internal unsafe IntPtr CreatePaintRegion()
    {
        // RGNDATAHEADER 后跟按行排列、不重叠的 RECT。
        int next = 8;
        if (regionData == null || regionData.Length < 8 + spans.Count * 4)
            regionData = new int[8 + spans.Capacity * 4];
        Rectangle area = spans[0];
        foreach (var span in spans)
        {
            regionData[next++] = span.Left;
            regionData[next++] = span.Top;
            regionData[next++] = span.Right;
            regionData[next++] = span.Bottom;
            area = Rectangle.Union(area, span);
        }
        regionData[0] = 32;
        regionData[1] = 1;
        regionData[2] = spans.Count;
        regionData[3] = spans.Count * 16;
        regionData[4] = area.Left;
        regionData[5] = area.Top;
        regionData[6] = area.Right;
        regionData[7] = area.Bottom;
        fixed (int* data = regionData)
            return Native.ExtCreateRegion(IntPtr.Zero, (uint)(next * sizeof(int)), new IntPtr(data));
    }
}
