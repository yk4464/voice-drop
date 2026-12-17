using System.Diagnostics;
using System.Globalization;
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
    private readonly Grid _row;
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

    private static readonly Brush Mint = ColorOf("#73F4C7"), Muted = ColorOf("#ADBBC5");
    private static readonly Brush Paper = ColorOf("#F3F7F9"), Coral = ColorOf("#FF858B"), Amber = ColorOf("#FFD08A");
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
        Width = 378; Height = 106;
        UseLayoutRounding = true;
        _clock = Label(15, Paper);
        _clock.FontFamily = new FontFamily("Cascadia Mono, Consolas");
        _clock.Margin = new Thickness(14, 0, 0, 0);
        _clock.MinWidth = 46;
        _text = Label(14, Paper);
        _text.TextTrimming = TextTrimming.CharacterEllipsis;
        _text.MaxWidth = 267;
        _text.Margin = new Thickness(10, 0, 0, 0);
        _badge = Label(15, Mint);
        _badge.FontFamily = new FontFamily("Segoe Fluent Icons, Segoe MDL2 Assets");
        _badge.HorizontalAlignment = HorizontalAlignment.Center;
        _indicator = new Border
        {
            Width = 28, Height = 28, CornerRadius = new CornerRadius(14), Child = _badge
        };
        _wave.Margin = new Thickness(14, 0, 0, 0);
        var strip = new StackPanel { Orientation = Orientation.Horizontal, VerticalAlignment = VerticalAlignment.Center };
        strip.Children.Add(_indicator);
        strip.Children.Add(_wave);
        strip.Children.Add(_clock);
        strip.Children.Add(_text);
        _capsule = new Border
        {
            CornerRadius = new CornerRadius(27), Height = 54, Padding = new Thickness(13, 0, 20, 0),
            HorizontalAlignment = HorizontalAlignment.Center, VerticalAlignment = VerticalAlignment.Center,
            BorderBrush = ColorOf("#435E6A70"), BorderThickness = new Thickness(1), Child = strip,
            Background = new LinearGradientBrush(Color.FromArgb(248, 30, 35, 42), Color.FromArgb(242, 17, 20, 27), 85),
            Effect = new DropShadowEffect { BlurRadius = 25, ShadowDepth = 6, Direction = 270, Opacity = .33, Color = Colors.Black },
            RenderTransform = _rise
        };
        _row = new Grid();
        _row.Children.Add(_capsule);
        Content = _row;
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
        _state = item.Phase;
        bool recording = item.Phase == Phase.Recording;
        var (glyph, ink) = item.Phase switch
        {
            Phase.Recording => ("\uE720", Mint),
            Phase.Starting => ("\uE720", Muted),
            Phase.Processing => ("\uE895", Mint),
            Phase.Cancel => ("\uE711", Muted),
            Phase.Error => ("\uEA39", Coral),
            Phase.Warning => ("\uE7BA", Amber),
            _ => ("\uE73E", Mint)
        };
        _badge.Text = glyph;
        _badge.Foreground = ink;
        var color = ((SolidColorBrush)ink).Color;
        _indicator.Background = new SolidColorBrush(Color.FromArgb(31, color.R, color.G, color.B));
        _text.Text = item.Message;
        _text.Visibility = recording ? Visibility.Collapsed : Visibility.Visible;
        _wave.Visibility = _clock.Visibility = recording ? Visibility.Visible : Visibility.Collapsed;
        _clock.Text = "00:00";
        if (recording)
        {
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
            _capsule.BeginAnimation(OpacityProperty, Motion(0, 1, 145));
            _rise.BeginAnimation(TranslateTransform.YProperty, Motion(10, 0, 205));
        }
        else
        {
            _capsule.BeginAnimation(OpacityProperty, null);
            _rise.BeginAnimation(TranslateTransform.YProperty, null);
        }

        if (item.Phase is Phase.Starting or Phase.Processing or Phase.Recording) return;
        _dismiss.Interval = TimeSpan.FromMilliseconds(item.Phase is Phase.Error or Phase.Warning ? 2600 : 1350);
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
        _rise.BeginAnimation(TranslateTransform.YProperty, Motion(0, 8, 160));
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
    private readonly double[] _bars = new double[28];
    private static readonly Brush Ink = Overlay.ColorOf("#78EAC4");
    private double _offset;
    private double _smooth;

    public Waveform()
    {
        Width = 130; Height = 32;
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
            double height = 3 + 26 * _bars[i];
            double x = (i - _offset) * 5;
            dc.DrawRoundedRectangle(Ink, null, new Rect(x, (Height - height) / 2, 2.8, height), 1.4, 1.4);
        }
    }
}
