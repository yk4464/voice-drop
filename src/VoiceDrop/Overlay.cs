using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Windows.Interop;

namespace VoiceDrop;

internal sealed class Overlay : Window
{
    private readonly Func<float> _volume;
    private readonly Func<Point> _screenPointer;
    private readonly VoicePill _pill = new();
    private readonly Stopwatch _time = Stopwatch.StartNew();
    private nint _handle;
    private bool _animating;

    public Overlay(Func<float> volume, Action cancel, Action finish, Func<Point>? screenPointer = null)
    {
        _volume = volume;
        _screenPointer = screenPointer ?? ReadPointer;
        Title = "VoiceDrop 录音提示";
        Background = Brushes.Transparent;
        WindowStyle = WindowStyle.None;
        ResizeMode = ResizeMode.NoResize;
        ShowInTaskbar = false;
        ShowActivated = false;
        AllowsTransparency = true;
        Topmost = true;
        Focusable = false;
        _pill.CancelRequested += cancel;
        _pill.FinishRequested += finish;
        Width = _pill.Width;
        Height = _pill.Height;
        Content = _pill;
        SourceInitialized += (_, _) =>
        {
            _handle = new WindowInteropHelper(this).Handle;
            HwndSource.FromHwnd(_handle)?.AddHook(HitTest);
        };
        Closed += (_, _) => StopRefresh();
    }

    private void SetInteractive(bool recording)
    {
        // WS_EX_NOACTIVATE 始终保留。非录音阶段恢复 WS_EX_TRANSPARENT，跨进程也能穿透。
        var flags = GetWindowLongPtrW(_handle, -20) | 0x08000000 | 0x80;
        SetWindowLongPtrW(_handle, -20, recording ? flags & ~0x20 : flags | 0x20);
    }

    private nint HitTest(nint hwnd, int msg, nint w, nint l, ref bool handled)
    {
        if (msg == 0x84)
        {
            var screen = new Point((short)l, (short)(l >> 16));
            handled = true;
            return _pill.ContainsPointer(_pill.PointFromScreen(screen)) ? 1 : -1;
        }
        if (msg == 0x21) { handled = true; return 3; }
        return 0;
    }

    public void Present(Feedback item)
    {
        if (!IsVisible && item.Phase == Phase.Attached) return;
        if (_handle == 0) new WindowInteropHelper(this).EnsureHandle();
        SetInteractive(item.Phase == Phase.Recording);
        if (!IsVisible)
        {
            Position(item.Anchor);
            Show();
            Position(item.Anchor);
        }
        _pill.Present(item.Phase, item.Message, _time.Elapsed.TotalSeconds);
        if (_animating) return;
        _animating = true;
        CompositionTarget.Rendering += RenderFrame;
    }

    private static Point ReadPointer()
    {
        var p = System.Windows.Forms.Cursor.Position;
        return new Point(p.X, p.Y);
    }

    private void RenderFrame(object? sender, EventArgs e)
    {
        // 透明区不产生 MouseEnter。只在录音帧读取屏幕坐标，不扩大窗口的点击范围。
        if (_pill.Measuring) _pill.UpdatePointer(_pill.PointFromScreen(_screenPointer()));
        _pill.Step(_time.Elapsed.TotalSeconds, _pill.Measuring ? _volume() : 0);
        if (!_pill.InMotion) StopRefresh();
        if (!_pill.VisibleNow) Hide();
    }

    private void StopRefresh()
    {
        if (!_animating) return;
        _animating = false;
        CompositionTarget.Rendering -= RenderFrame;
    }

    private void Position(nint hwnd)
    {
        nint monitor = MonitorFromWindow(hwnd, 2);
        var info = new MonitorInfo { Size = Marshal.SizeOf<MonitorInfo>() };
        if (!GetMonitorInfoW(monitor, ref info)) return;
        double scale = GetDpiForMonitor(monitor, 0, out uint xDpi, out _) == 0 ? xDpi / 96d : 1;
        int w = (int)Math.Round(Width * scale), h = (int)Math.Round(Height * scale);
        int x = info.Work.Left + (info.Work.Right - info.Work.Left - w) / 2;
        int y = info.Work.Bottom - h - (int)Math.Round(14 * scale);
        SetWindowPos(_handle, -1, x, y, w, h, 0x0010 | 0x0200);
    }

    [StructLayout(LayoutKind.Sequential)] private struct Area { internal int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)] private struct MonitorInfo { internal int Size; internal Area Bounds, Work; internal int Flags; }
    [DllImport("user32.dll")] private static extern nint GetWindowLongPtrW(nint h, int index);
    [DllImport("user32.dll")] private static extern nint SetWindowLongPtrW(nint h, int index, nint value);
    [DllImport("user32.dll")] private static extern nint MonitorFromWindow(nint h, uint flags);
    [DllImport("user32.dll")] private static extern bool GetMonitorInfoW(nint monitor, ref MonitorInfo info);
    [DllImport("shcore.dll")] private static extern int GetDpiForMonitor(nint monitor, int type, out uint dx, out uint dy);
    [DllImport("user32.dll")] private static extern bool SetWindowPos(nint h, nint order, int x, int y, int w, int height, uint flags);
}
