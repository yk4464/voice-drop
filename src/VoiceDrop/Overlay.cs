using System.Diagnostics;
using System.Windows.Documents;
using System.Runtime.InteropServices;
using System.Windows.Interop;
using System.Windows.Media.Animation;
using System.Windows.Media.Effects;

namespace VoiceDrop;

internal sealed class Overlay : Window
{
    private readonly Func<float> _volume;
    private readonly Waveform _wave = new();
    private readonly TextBlock _clock;
    private readonly TextBlock _text;
    private readonly TextBlock _badge;
    private readonly Border _indicator;
    private readonly Border _capsule;
    private readonly TranslateTransform _rise = new();
    private readonly DispatcherTimer _dismiss = new();
    private readonly Stopwatch _watch = new();
    private nint _handle;
    private long _lastTick;
    private long _lastPacket;
    private long _second;
    private int _sequence;
    private bool _animating;
    private Phase _state;

    private static readonly Brush Muted = ColorOf("#C5C4C9");
    private static readonly Brush Paper = ColorOf("#FCFAF8"), Coral = ColorOf("#FF745F"), Amber = ColorOf("#FFD08A");
    internal static Brush ColorOf(string value)
    {
        var brush = new SolidColorBrush((Color)ColorConverter.ConvertFromString(value));
        brush.Freeze();
        return brush;
    }

    private static TextBlock Label(double size, Brush ink) => new()
    {
        VerticalAlignment = VerticalAlignment.Center,
        Foreground = ink, FontSize = size,
        FontFamily = new FontFamily("Segoe UI Variable Text, Microsoft YaHei UI"),
        FontWeight = FontWeights.Medium
    };

    internal Overlay(Func<float> volume)
    {
        _volume = volume;
        Title = "VoiceDrop 录音提示";
        Background = Brushes.Transparent;
        WindowStyle = WindowStyle.None;
        ResizeMode = ResizeMode.NoResize;
        ShowInTaskbar = false;
        ShowActivated = false;
        AllowsTransparency = true;
        Topmost = true;
        Focusable = IsHitTestVisible = false;
        Width = 332; Height = 72;
        UseLayoutRounding = true;
        _clock = Label(12, Paper);
        _clock.FontFamily = new FontFamily("Segoe UI Variable Text, Segoe UI");
        Typography.SetNumeralAlignment(_clock, FontNumeralAlignment.Tabular);
        _clock.Margin = new Thickness(11, -1, 0, 0);
        _clock.MinWidth = 31;
        _text = Label(12.5, Paper);
        _text.TextTrimming = TextTrimming.CharacterEllipsis;
        _text.MaxWidth = 267;
        _text.Margin = new Thickness(10, 0, 0, 0);
        _badge = Label(12, Paper);
        _badge.FontFamily = new FontFamily("Segoe Fluent Icons, Segoe MDL2 Assets");
        _badge.HorizontalAlignment = HorizontalAlignment.Center;
        _indicator = new Border
        {
            Width = 13, Height = 14, CornerRadius = new CornerRadius(8), Child = _badge
        };
        _wave.Margin = new Thickness(11, 0, 0, 0);
        var strip = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
        strip.Children.Add(_indicator);
        strip.Children.Add(_wave);
        strip.Children.Add(_clock);
        strip.Children.Add(_text);
        _capsule = new Border
        {
            CornerRadius = new CornerRadius(18), Height = 36, Padding = new Thickness(13, 0, 14, 0),
            HorizontalAlignment = HorizontalAlignment.Center, VerticalAlignment = VerticalAlignment.Center,
            BorderBrush = ColorOf("#34FFFFFF"), BorderThickness = new Thickness(1), Child = strip,
            Background = new LinearGradientBrush(Color.FromArgb(246, 35, 35, 36), Color.FromArgb(243, 18, 18, 19), 85),
            Effect = new DropShadowEffect { BlurRadius = 14, ShadowDepth = 3, Direction = 270, Opacity = .32, Color = Colors.Black },
            RenderTransform = _rise
        };
        Content = new Grid { Children = { _capsule } };
        _dismiss.Tick += (_, _) => Dismiss();
        SourceInitialized += (_, _) =>
        {
            _handle = new WindowInteropHelper(this).Handle;
            var flags = GetWindowLongPtrW(_handle, -20);
            SetWindowLongPtrW(_handle, -20, flags | 0x08000000 | 0x80 | 0x20);
            HwndSource.FromHwnd(_handle)?.AddHook(HitTest);
        };
        Closed += (_, _) => { StopMeter(); _dismiss.Stop(); };
    }

    private static nint HitTest(nint hwnd, int msg, nint w, nint l, ref bool handled)
    {
        if (msg == 0x84) { handled = true; return -1; }
        if (msg == 0x21) { handled = true; return 3; }
        return 0;
    }

    public void Present(Feedback item)
    {
        _dismiss.Stop();
        _sequence++;
        StopMeter();
        var previous = _state;
        _state = item.Phase;
        bool recording = item.Phase == Phase.Recording;
        bool silentSuccess = item.Phase == Phase.Success && item.Message is "附件已就绪" or "已提交";
        if (silentSuccess)
        {
            if (IsVisible) Dismiss();
            return;
        }
        bool saving = item.Phase == Phase.Processing && previous == Phase.Recording && IsVisible;
        bool useMeter = recording || saving;
        var (glyph, ink) = item.Phase switch
        {
            Phase.Recording => ("", Coral),
            Phase.Starting => ("\uE720", Muted),
            Phase.Processing => ("\uE895", Paper),
            Phase.Cancel => ("\uE711", Muted),
            Phase.Error => ("\uEA39", Coral),
            Phase.Warning => ("\uE7BA", Amber),
            _ => ("\uE73E", Paper)
        };
        _badge.Text = glyph;
        _badge.Foreground = ink;
        _indicator.Width = _indicator.Height = useMeter ? 7 : 14;
        _indicator.Background = useMeter ? (recording ? Coral : Muted) : Brushes.Transparent;
        _badge.Visibility = useMeter ? Visibility.Collapsed : Visibility.Visible;
        _text.Text = item.Message;
        _text.Visibility = useMeter ? Visibility.Collapsed : Visibility.Visible;
        _wave.Visibility = _clock.Visibility = useMeter ? Visibility.Visible : Visibility.Collapsed;
        _wave.Opacity = saving ? .55 : 1;
        if (recording)
        {
            _clock.Text = "00:00";
            _lastTick = _lastPacket = _second = 0;
            _wave.Reset();
            _watch.Restart();
            _animating = true;
            CompositionTarget.Rendering += Tick;
        }

        bool enter = !IsVisible || _capsule.Opacity < .99;
        if (!IsVisible)
        {
            new WindowInteropHelper(this).EnsureHandle();
            Position(item.Anchor);
            Show();
            Position(item.Anchor);
        }
        if (enter)
        {
            _capsule.BeginAnimation(OpacityProperty, Motion(0, 1, 115));
            _rise.BeginAnimation(TranslateTransform.YProperty, Motion(6, 0, 180));
        }
        else
        {
            _capsule.BeginAnimation(OpacityProperty, null);
            _rise.BeginAnimation(TranslateTransform.YProperty, null);
        }

        if (item.Phase is Phase.Starting or Phase.Processing or Phase.Recording) return;
        _dismiss.Interval = TimeSpan.FromMilliseconds(item.Phase is Phase.Error or Phase.Warning ? 2300 : 820);
        _dismiss.Start();
    }

    private void Tick(object? sender, EventArgs args)
    {
        if (_state != Phase.Recording) return;
        long now = _watch.ElapsedMilliseconds;
        if (now - _lastTick < 16) return;
        _lastTick = now;
        if (now - _lastPacket >= 42)
        {
            _lastPacket = now;
            _wave.Push(_volume());
        }
        _wave.Draw((now - _lastPacket) / 42d);
        if (now / 1000 != _second)
        {
            _second = now / 1000;
            _clock.Text = $"{_second / 60:00}:{_second % 60:00}";
        }
    }

    private void StopMeter()
    {
        if (!_animating) return;
        _watch.Stop();
        CompositionTarget.Rendering -= Tick;
        _animating = false;
    }

    private void Dismiss()
    {
        _dismiss.Stop();
        int sequence = _sequence;
        var fade = Motion(1, 0, 150);
        fade.Completed += (_, _) =>
        {
            if (_sequence == sequence && IsLoaded) Hide();
        };
        _capsule.BeginAnimation(OpacityProperty, fade);
        _rise.BeginAnimation(TranslateTransform.YProperty, Motion(0, 5, 150));
    }

    private static DoubleAnimation Motion(double from, double to, int ms) =>
        new(from, to, TimeSpan.FromMilliseconds(ms)) { EasingFunction = new CubicEase { EasingMode = EasingMode.EaseOut } };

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

internal sealed class Waveform : FrameworkElement
{
    private readonly double[] _bars = new double[20];
    private static readonly Brush Ink = Overlay.ColorOf("#FCFAF8");
    private double _offset;
    private double _smooth;

    public Waveform()
    {
        Width = 74; Height = 20;
        ClipToBounds = true;
        VerticalAlignment = VerticalAlignment.Center;
    }

    internal void Reset()
    {
        Array.Clear(_bars);
        _smooth = 0;
        Draw(0);
    }

    internal void Push(float level)
    {
        double normalized = Math.Clamp((20 * Math.Log10(Math.Max(level, 0.0001f)) + 56) / 52, 0, 1);
        _smooth = Math.Max(normalized, _smooth * .70);
        Array.Copy(_bars, 1, _bars, 0, _bars.Length - 1);
        _bars[^1] = _smooth;
    }

    internal void Draw(double phase)
    {
        _offset = Math.Clamp(phase, 0, 1);
        InvalidateVisual();
    }

    protected override void OnRender(DrawingContext dc)
    {
        for (int i = 0; i < _bars.Length; i++)
        {
            double height = 2 + 16 * _bars[i];
            double x = (i - _offset) * 4;
            dc.DrawRoundedRectangle(Ink, null, new Rect(x, (Height - height) / 2, 2, height), 1, 1);
        }
    }
}
