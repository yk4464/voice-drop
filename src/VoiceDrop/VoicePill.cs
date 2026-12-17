using System.Globalization;

namespace VoiceDrop;

/// <summary>所有坐标均为设备无关像素。录音能量取自采集线程，动画由合成器逐帧推进。</summary>
internal sealed class VoicePill : FrameworkElement
{
    private const int Columns = 19;
    private const double Interval = .036;
    private static readonly Typeface ClockFace = new(new FontFamily("Segoe UI Variable Text, Segoe UI"),
        FontStyles.Normal, FontWeights.SemiBold, FontStretches.Normal);
    private static readonly Typeface MessageFace = new(new FontFamily("Microsoft YaHei UI, Segoe UI"),
        FontStyles.Normal, FontWeights.Normal, FontStretches.Normal);
    private static readonly Brush White = Solid(249, 248, 247);
    private static readonly Brush RecordDot = Solid(255, 102, 80);
    private static readonly Brush DotGlow = Solid(255, 101, 78, 35);
    private static readonly Brush Muted = Solid(172, 170, 174);
    private static readonly Brush Gold = Solid(255, 192, 121);
    private static readonly Brush Fill = Gradient();
    private static readonly Pen Rim = Stroke(Solid(255, 255, 255, 39), .75);
    private static readonly Brush[] Shadow = Enumerable.Range(1, 7)
        .Select(i => Solid(0, 0, 0, (byte)(22 - 3 * i))).ToArray();
    private static readonly Pen Tick = Stroke(White, 1.7);
    private static readonly Pen Cancel = Stroke(Muted, 1.55);
    private static readonly Pen Warning = Stroke(Gold, 1.8);
    private static readonly Pen Error = Stroke(RecordDot, 1.8);
    private readonly double[] _energy = new double[Columns + 1];
    private readonly double[] _heights = new double[Columns];
    private readonly double[] _velocity = new double[Columns];
    private readonly TranslateTransform _move = new();
    private readonly ScaleTransform _scale = new(1, 1);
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

    public VoicePill()
    {
        Width = 334; Height = 76;
        IsHitTestVisible = false;
        SnapsToDevicePixels = false;
        UseLayoutRounding = false;
        TextOptions.SetTextFormattingMode(this, TextFormattingMode.Ideal);
    }

    private static Brush Solid(byte r, byte g, byte b, byte a = 255)
    {
        var value = new SolidColorBrush(Color.FromArgb(a, r, g, b));
        value.Freeze();
        return value;
    }

    private static Brush Gradient()
    {
        var value = new LinearGradientBrush(Color.FromArgb(246, 35, 35, 38), Color.FromArgb(246, 18, 18, 20), 90);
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
        if (phase == Phase.Attached)
        {
            ClosePill();
            return;
        }

        bool wasMeter = _meter && _visible;
        if (!_visible)
        {
            _width = 28; _height = 24; _pop = .72;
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
            _target = phase == Phase.Recording ? 154 : 124;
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
            clock ? ClockFace : MessageFace, clock ? 12 : 12.5, White, VisualTreeHelper.GetDpi(this).PixelsPerDip);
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
        if (_closing && age >= .21)
        {
            _visible = false;
            InvalidateVisual();
            return;
        }
        Spring(ref _width, ref _widthSpeed, _target, dt, _closing ? 27 : 23, _closing ? .92 : .69);
        Spring(ref _height, ref _heightSpeed, _closing ? 20 : 34, dt, 28, .63);
        Spring(ref _pop, ref _popSpeed, _closing ? .74 : 1, dt, 25, .64);
        _alpha = _closing ? 1 - Ease((age - .035) / .175) : Math.Min(1, _alpha + dt / .084);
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
                double shape = .60 + .40 * Math.Sin((i + .5) * Math.PI / Columns);
                double level = _energy[i] + (_energy[i + 1] - _energy[i]) * fraction;
                double target = Measuring ? shape * level : 0;
                Spring(ref _heights[i], ref _velocity[i], target, dt, 80, .74);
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
        double width = Math.Clamp(_width, 24, 308), h = Math.Clamp(_height, 18, 38);
        _move.X = Width / 2;
        _move.Y = Height / 2 + (1 - _pop) * 24;
        _scale.ScaleX = _scale.ScaleY = _pop;
        dc.PushTransform(_move);
        dc.PushTransform(_scale);
        dc.PushOpacity(_alpha);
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
                double height = 2.15 + 15.5 * Math.Max(0, _heights[i]) * open;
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
