using System.Globalization;

namespace VoiceDrop;

/// <summary>所有坐标均为设备无关像素。录音能量取自采集线程，动画由合成器逐帧推进。</summary>
internal sealed partial class VoicePill : Grid
{
    private const int Columns = 19;
    private const double Interval = .036;
    private const double MeterWidth = 154;
    private const double ButtonOffset = MeterWidth / 2 + 21;
    private static readonly Typeface ClockFace = new(new FontFamily("Segoe UI Variable Text, Segoe UI"),
        FontStyles.Normal, FontWeights.SemiBold, FontStretches.Normal);
    private static readonly Typeface MessageFace = new(new FontFamily("Microsoft YaHei UI, Segoe UI"),
        FontStyles.Normal, FontWeights.Normal, FontStretches.Normal);
    private static readonly Brush White = Solid(249, 249, 249);
    private static readonly Brush RecordDot = Solid(255, 102, 80);
    private static readonly Brush DotGlow = Solid(255, 101, 78, 35);
    private static readonly Brush Muted = Solid(167, 167, 167);
    private static readonly Brush HitArea = Solid(0, 0, 0, 1);
    private static readonly Brush Fill = Gradient();
    private static readonly Pen Rim = Stroke(Solid(255, 255, 255, 39), .75);
    private static readonly Brush[] Shadow = Enumerable.Range(1, 7)
        .Select(i => Solid(0, 0, 0, (byte)(22 - 3 * i))).ToArray();
    private static readonly Pen Tick = Stroke(White, 1.7);
    private static readonly Pen Cancel = Stroke(Muted, 1.55);
    private static readonly Pen Warning = Stroke(Solid(255, 192, 121), 1.8);
    private static readonly Pen Error = Stroke(RecordDot, 1.8);
    private readonly double[] _energy = new double[Columns + 1];
    private readonly double[] _heights = new double[Columns];
    private readonly double[] _velocity = new double[Columns];
    private readonly TranslateTransform _move = new();
    private readonly ScaleTransform _scale = new(1, 1);
    private double _expansion, _expansionSpeed, _exitOpacity;
    private bool _hovered, _submitted;
    private Phase _phase;
    private double _time, _since, _last, _meterStart, _nextSample, _hideAt;
    private double _width, _widthSpeed, _height, _heightSpeed, _target, _pop, _popSpeed, _alpha;
    private double _peak;
    private long _second = -1;
    private FormattedText? _label;
    private bool _closing, _meter, _visible;
    public bool VisibleNow => _visible;
    public bool Measuring => _phase == Phase.Recording && !_closing && _visible;
    public bool InMotion => _visible && (Measuring || _closing || _time - _since < .65 || _hideAt < double.MaxValue);
    public double BodyWidth => _width;
    public double BodyHeight => _height;
    public event Action? CancelRequested;
    public event Action? FinishRequested;

    public VoicePill()
    {
        InitializeComponent();
        CancelButton.Click += (_, _) => Submit(CancelRequested);
        FinishButton.Click += (_, _) => Submit(FinishRequested);
    }

    internal void SetHovered(bool hovered) => _hovered = hovered && Measuring && !_submitted;

    internal void UpdatePointer(Point p)
    {
        // 两侧尚未显示的按钮也能直接接近。移出时多留一点余量，避免在边缘反复开合。
        double radius = _hovered ? 42 : 34;
        double x = Math.Max(0, Math.Abs(p.X - Width / 2) - ButtonOffset);
        double y = p.Y - Height / 2;
        SetHovered(x * x + y * y <= radius * radius);
    }

    private void Submit(Action? action)
    {
        if (!Measuring || _submitted || !Actions.IsHitTestVisible) return;
        _submitted = true;
        _hovered = Actions.IsHitTestVisible = false;
        action?.Invoke();
    }

    // 阴影和透明留白不占用下方应用的鼠标区域。展开时保留到两侧按钮的连续路径。
    internal bool ContainsPointer(Point p)
    {
        if (!Measuring || _submitted || _alpha <= 0) return false;
        double h = _hovered ? 36 : _height;
        double w = _hovered ? 2 * ButtonOffset + h : BodyWidth;
        double x = Math.Max(0, Math.Abs(p.X - Width / 2) / _pop - (w - h) / 2);
        double y = (p.Y - Height / 2 - (1 - _pop) * 24) / _pop;
        return x * x + y * y <= h * h / 4;
    }

    private static Brush Solid(byte r, byte g, byte b, byte a = 255)
    {
        var value = new SolidColorBrush(Color.FromArgb(a, r, g, b));
        value.Freeze();
        return value;
    }

    private static Brush Gradient()
    {
        var value = new LinearGradientBrush(Color.FromArgb(251, 28, 28, 31), Color.FromArgb(251, 9, 9, 11), 90);
        value.Freeze();
        return value;
    }

    private static Pen Stroke(Brush brush, double width)
    {
        var pen = new Pen(brush, width) { StartLineCap = PenLineCap.Round, EndLineCap = PenLineCap.Round, LineJoin = PenLineJoin.Round };
        pen.Freeze();
        return pen;
    }

    internal void Present(Phase phase, string message, double now)
    {
        _time = _since = _last = now;
        _hideAt = double.MaxValue;
        _hovered = _submitted = Actions.IsHitTestVisible = false;
        if (phase == Phase.Attached)
        {
            ClosePill();
            return;
        }

        bool wasMeter = _meter && _visible;
        if (!_visible)
        {
            _width = 36; _height = 24; _pop = .91;
            _expansion = _expansionSpeed = 0;
            _widthSpeed = _heightSpeed = _popSpeed = _alpha = 0;
        }
        _visible = true;
        _phase = phase;
        _closing = false;
        _meter = phase == Phase.Recording || wasMeter && phase == Phase.Processing;
        if (_meter)
        {
            if (phase == Phase.Recording)
            {
                Array.Clear(_heights); Array.Clear(_velocity); Array.Clear(_energy);
                _peak = 0;
                _meterStart = _nextSample = now;
                _second = -1;
                UpdateClock();
            }
            _target = phase == Phase.Recording ? MeterWidth : 124;
        }
        else
        {
            _label = Text(message, false);
            _target = Math.Clamp(50 + _label.Width, 92, 296);
            _hideAt = phase switch
            {
                Phase.Error or Phase.Warning => now + 2.4,
                Phase.Success or Phase.Cancel => now + .93,
                _ => double.MaxValue
            };
        }
        InvalidateVisual();
    }

    private FormattedText Text(string content, bool clock)
    {
        var text = new FormattedText(content, CultureInfo.CurrentUICulture, FlowDirection.LeftToRight,
            clock ? ClockFace : MessageFace, 13, White, VisualTreeHelper.GetDpi(this).PixelsPerDip);
        if (!clock)
        {
            text.MaxTextWidth = Math.Min(246, Math.Ceiling(text.WidthIncludingTrailingWhitespace + 1));
            text.MaxLineCount = 1;
            text.Trimming = TextTrimming.CharacterEllipsis;
        }
        return text;
    }

    private void UpdateClock()
    {
        long sec = Math.Max(0, (long)(_time - _meterStart));
        if (sec == _second) return;
        _second = sec;
        _label = Text($"{sec / 60:00}:{sec % 60:00}", true);
    }

    private void ClosePill()
    {
        _closing = true;
        _exitOpacity = _alpha;
        _hovered = Actions.IsHitTestVisible = false;
        _since = _time;
        _hideAt = double.MaxValue;
        _target = 34;
    }

    // 欠阻尼弹簧的解析解。按实际时间步长计算，避免高刷新率下动效变慢。
    private static void Spring(ref double value, ref double speed, double end, double seconds, double omega, double damping)
    {
        double offset = value - end;
        double drag = damping * omega;
        double frequency = omega * Math.Sqrt(1 - damping * damping);
        var (s, c) = Math.SinCos(frequency * seconds);
        double decay = Math.Exp(-drag * seconds);
        value = end + decay * (offset * c + (speed + drag * offset) * s / frequency);
        speed = decay * (speed * c - (drag * speed + omega * omega * offset) * s / frequency);
    }

    public void Step(double seconds, float peak)
    {
        if (!_visible) return;
        double dt = Math.Clamp(seconds - _last, 0, .12);
        _time = _last = seconds;
        if (_time >= _hideAt) ClosePill();
        double age = _time - _since;
        bool animate = SystemParameters.ClientAreaAnimation;
        if (_closing && age >= (animate ? .19 : .1))
        {
            _visible = false;
            Actions.Opacity = 0;
            InvalidateVisual();
            return;
        }
        double height = Measuring ? 36 : 34;
        if (animate)
        {
            Spring(ref _width, ref _widthSpeed, _target, dt, _closing ? 32 : 26, _closing ? .9 : .66);
            Spring(ref _height, ref _heightSpeed, _closing ? 20 : height, dt, 32, .61);
            Spring(ref _pop, ref _popSpeed, _closing ? .9 : 1, dt, 28, .6);
            Spring(ref _expansion, ref _expansionSpeed, _hovered ? 1 : 0, dt, _hovered ? 29 : 36, _hovered ? .64 : .84);
        }
        else
        {
            if (!_closing) { _width = _target; _height = height; }
            _expansion = _hovered ? 1 : 0;
            _pop = 1;
            _widthSpeed = _heightSpeed = _popSpeed = _expansionSpeed = 0;
        }
        _alpha = _closing ? _exitOpacity * (1 - Ease(age / (animate ? .19 : .1))) : Math.Min(1, _alpha + dt / .084);
        double reveal = Ease((_expansion - .14) / .76) * Ease((_width - 128) / 24);
        Actions.Opacity = reveal * _alpha;
        Actions.IsHitTestVisible = _hovered && reveal > .65;
        FinishOffset.X = animate ? ButtonOffset - 15 * (1 - _expansion) : ButtonOffset;
        CancelOffset.X = -FinishOffset.X;
        if (_meter)
        {
            if (Measuring)
            {
                UpdateClock();
                _peak = Math.Max(_peak, peak);
                if (_time >= _nextSample)
                {
                    Array.Copy(_energy, 1, _energy, 0, Columns);
                    _energy[^1] = Math.Pow(Math.Clamp((20 * Math.Log10(Math.Max(_peak, .00001)) + 59) / 58, 0, 1), 1.45);
                    _peak = 0;
                    _nextSample = Math.Max(_nextSample + Interval, _time + .003);
                }
            }
            double fraction = Ease(1 - (_nextSample - _time) / Interval);
            for (int i = 0; i < Columns; i++)
            {
                double shape = .78 + .22 * Math.Sin((i + .5) * Math.PI / Columns);
                double level = _energy[i] + (_energy[i + 1] - _energy[i]) * fraction;
                double target = Measuring ? shape * level : 0;
                Spring(ref _heights[i], ref _velocity[i], target, dt, 65, .72);
            }
        }
        InvalidateVisual();
    }

    private static double Ease(double t)
    {
        t = Math.Clamp(t, 0, 1);
        return t * t * (3 - 2 * t);
    }

    protected override void OnRender(DrawingContext dc)
    {
        if (!_visible || _alpha <= 0) return;
        double width = Math.Clamp(_width, 24, 308), h = Math.Clamp(_height, 18, 48);
        _move.X = Width / 2;
        _move.Y = Height / 2 + (1 - _pop) * 24;
        _scale.ScaleX = _scale.ScaleY = _pop;
        dc.PushTransform(_move);
        dc.PushTransform(_scale);
        dc.PushOpacity(_alpha);
        // Windows 分层窗口会跳过完全透明的像素，圆钮和主体之间需要可命中的窄缝。
        if (_hovered)
            dc.DrawRoundedRectangle(HitArea, null, new Rect(-ButtonOffset - 18, -18, 2 * ButtonOffset + 36, 36), 18, 18);
        var rect = new Rect(-width / 2, -h / 2, width, h);
        for (int i = 0; i < Shadow.Length; i++)
        {
            var shadow = Rect.Inflate(rect, i + 1, i + 1);
            shadow.Offset(0, 2 + i * .28);
            dc.DrawRoundedRectangle(Shadow[i], null, shadow, shadow.Height / 2, shadow.Height / 2);
        }
        dc.DrawRoundedRectangle(Fill, Rim, rect, h / 2, h / 2);

        double open = Ease((width - 30) / Math.Max(35, (_closing ? 122 : _target - 30)));
        double indicator = (17 - width / 2) * Ease((width - 32) / 55);
        if (_meter)
        {
            double vitality = Measuring ? _heights[^1] : 0;
            if (Measuring)
                dc.DrawEllipse(DotGlow, null, new Point(indicator, 0), 5.2 + vitality * 1.8, 5.2 + vitality * 1.8);
            double radius = 3.15 + vitality * .7;
            dc.DrawEllipse(Measuring ? RecordDot : Muted, null, new Point(indicator, 0), radius, radius);
            dc.PushOpacity(open);
            double start = indicator + 13;
            double gap = Math.Max(0, (width - 85) / (Columns - 1));
            for (int i = 0; i < Columns; i++)
            {
                double height = 2.35 + 19.5 * Math.Max(0, _heights[i]) * open;
                double x = start + gap * i;
                if (gap < 1 && i > 0) break;
                double edge = Math.Min(i, Columns - i - 1);
                if (edge < 3) dc.PushOpacity(.48 + .16 * edge);
                dc.DrawRoundedRectangle(White, null, new Rect(x - 1.06, -height / 2, 2.12, height), 1.06, 1.06);
                if (edge < 3) dc.Pop();
            }
            if (_label != null && width > 105)
            {
                dc.PushOpacity(Ease((width - 105) / 31));
                dc.DrawText(_label, new Point(width / 2 - 15 - _label.Width, -_label.Height / 2 - .25));
                dc.Pop();
            }
            dc.Pop();
        }
        else
        {
            var point = new Point(indicator + 1, 0);
            DrawStatus(dc, point);
            if (_label != null && width > 58)
            {
                dc.PushOpacity(Ease((width - 58) / Math.Max(_label.Width - 12, 25)));
                dc.PushClip(new RectangleGeometry(new Rect(indicator + 12, -h / 2, width - 41, h)));
                dc.DrawText(_label, new Point(indicator + 14, -_label.Height / 2));
                dc.Pop();
                dc.Pop();
            }
        }
        dc.Pop(); dc.Pop(); dc.Pop();
    }

    private void DrawStatus(DrawingContext dc, Point p)
    {
        switch (_phase)
        {
            case Phase.Success:
                dc.DrawLine(Tick, new Point(p.X - 4.5, 0), new Point(p.X - 1.3, 3.2));
                dc.DrawLine(Tick, new Point(p.X - 1.3, 3.2), new Point(p.X + 5, -3.3));
                break;
            case Phase.Cancel:
                dc.DrawLine(Cancel, new Point(p.X - 3, -3), new Point(p.X + 3, 3));
                dc.DrawLine(Cancel, new Point(p.X - 3, 3), new Point(p.X + 3, -3));
                break;
            case Phase.Error or Phase.Warning:
                Pen pen = _phase == Phase.Warning ? Warning : Error;
                dc.DrawLine(pen, new Point(p.X, -4.7), new Point(p.X, .8));
                dc.DrawEllipse(pen.Brush, null, new Point(p.X, 4.2), 1, 1);
                break;
            default:
                dc.DrawEllipse(Muted, null, p, 3.1, 3.1);
                break;
        }
    }
}
