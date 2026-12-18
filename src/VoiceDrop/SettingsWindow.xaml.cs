using System.Windows.Input;
using System.Windows.Media.Animation;
using System.Windows.Media.Imaging;
using Microsoft.Win32;
using System.Windows.Interop;
using System.Runtime.InteropServices;

namespace VoiceDrop;

internal partial class SettingsWindow : Window
{
    private record DeviceRow(string? Id, string Name, bool Missing = false)
    {
        public override string ToString() => Name;
    }
    private static readonly int[] Days = [1, 3, 7, 14, 30, 90, 0];
    private readonly Dictionary<AudioFormat, RadioButton> _formats;
    private readonly AppSettings _settings;
    private readonly RecordingLibrary _library;
    private readonly Action<AppSettings, bool> _save;
    private readonly Action<bool> _binding;
    private readonly Action<Clip> _copy;
    private readonly Func<bool> _busy;
    private readonly DispatcherTimer _keyTimeout = new() { Interval = TimeSpan.FromSeconds(6) };
    private Shortcut _hotkey;
    private bool _capturing;
    private int _modifier;
    private bool _loadingDevices;
    private bool _initialized;

    public SettingsWindow(AppSettings settings, RecordingLibrary library, Action<AppSettings, bool> save,
        Action<bool> binding, Action<Clip> copy, Func<bool>? busy = null)
    {
        _settings = settings;
        _library = library;
        _save = save;
        _binding = binding;
        _copy = copy;
        _busy = busy ?? (() => false);
        _hotkey = settings.Hotkey;
        InitializeComponent();
        // Window.Icon 默认取 ICO 的首帧，放大到侧栏尺寸会发虚。
        AppIcon.Source = ((BitmapFrame)Icon).Decoder!.Frames.MaxBy(frame => frame.PixelWidth);
        MaxHeight = Math.Max(MinHeight, SystemParameters.WorkArea.Height - 16);
        Height = Math.Min(Height, MaxHeight);
        KeyName.Text = _hotkey.DisplayName;
        (settings.Mode == TalkMode.Hold ? Hold : Toggle).IsChecked = true;
        _formats = new()
        {
            [AudioFormat.M4a] = M4a, [AudioFormat.Ogg] = Ogg,
            [AudioFormat.Mp3] = Mp3, [AudioFormat.Wav] = Wav
        };
        _formats[settings.Format].IsChecked = true;
        AutoSend.IsChecked = settings.AutoSend;
        (settings.Restricted ? Restricted : Everywhere).IsChecked = true;
        AppList.Text = string.Join(", ", settings.AllowedApps);
        Retention.ItemsSource = Days.Select(x => x == 0 ? "不自动清理" : $"{x} 天").ToArray();
        Retention.SelectedIndex = Array.IndexOf(Days, settings.KeepDays);
        Folder.Text = settings.Folder;
        RecordTab.IsChecked = true;
        _keyTimeout.Tick += (_, _) => StopBinding("未检测到按键，请试试菜单键或鼠标侧键。");
        try { Startup.IsChecked = LoginStartup.Enabled; }
        catch (Exception ex) { Startup.IsEnabled = false; Notify(ex.Message); }
        Startup.Checked += MoveSwitch;
        Startup.Unchecked += MoveSwitch;
        AutoSend.Checked += MoveSwitch;
        AutoSend.Unchecked += MoveSwitch;
        _initialized = true;
        RefreshHint();
        Loaded += (_, _) => RefreshDevices();
        Closed += (_, _) => { _keyTimeout.Stop(); StopBinding(); };
        SourceInitialized += (_, _) =>
        {
            int rounded = 2, dark = 1;
            var handle = new WindowInteropHelper(this).Handle;
            DwmSetWindowAttribute(handle, 33, ref rounded, sizeof(int));
            DwmSetWindowAttribute(handle, 20, ref dark, sizeof(int));
        };
        Activated += (_, _) => _binding(_capturing || AppList.IsKeyboardFocused || Folder.IsKeyboardFocused);
        AppList.GotKeyboardFocus += (_, _) => _binding(true);
        AppList.LostKeyboardFocus += (_, _) => _binding(_capturing);
        Folder.GotKeyboardFocus += (_, _) => _binding(true);
        Folder.LostKeyboardFocus += (_, _) => _binding(_capturing);
    }

    private static void MoveSwitch(object sender, RoutedEventArgs e)
    {
        if (!SystemParameters.ClientAreaAnimation) return;
        var toggle = (CheckBox)sender;
        if (toggle.Template.FindName("Slide", toggle) is not TranslateTransform slide) return;
        double from = slide.X + (toggle.IsChecked == true ? -18 : 18);
        slide.BeginAnimation(TranslateTransform.XProperty, new DoubleAnimation(from, 0, TimeSpan.FromMilliseconds(150))
            { EasingFunction = new CubicEase { EasingMode = EasingMode.EaseOut }, FillBehavior = FillBehavior.Stop });
    }

    internal void Notify(string message)
    {
        Status.Text = message;
        Status.Foreground = (Brush)FindResource("Warn");
    }

    private void RefreshHint()
    {
        KeyHint.Visibility = _hotkey.AffectsTyping ? Visibility.Visible : Visibility.Collapsed;
        KeyHint.Text = "此键会影响输入，建议限定生效范围。";
        KeyHint.Foreground = (Brush)FindResource("Warn");
    }

    private void SwitchTab(object sender, RoutedEventArgs e)
    {
        StopBinding();
        RecordingPanel.Visibility = sender == RecordTab ? Visibility.Visible : Visibility.Collapsed;
        DeliveryPanel.Visibility = sender == DeliveryTab ? Visibility.Visible : Visibility.Collapsed;
        HistoryPanel.Visibility = sender == HistoryTab ? Visibility.Visible : Visibility.Collapsed;
        Heading.Text = sender == HistoryTab ? "最近录音" : sender == DeliveryTab ? "发送与存储" : "录音设置";
        var easing = new CubicEase { EasingMode = EasingMode.EaseOut };
        double current = NavOffset.Y;
        NavOffset.BeginAnimation(TranslateTransform.YProperty, null);
        NavOffset.Y = ((RadioButton)sender).TranslatePoint(new Point(), (UIElement)NavHighlight.Parent).Y;
        if (_initialized && SystemParameters.ClientAreaAnimation)
        {
            NavOffset.BeginAnimation(TranslateTransform.YProperty,
                new DoubleAnimation(current, NavOffset.Y, TimeSpan.FromMilliseconds(180)) { EasingFunction = easing, FillBehavior = FillBehavior.Stop });
            PageOffset.BeginAnimation(TranslateTransform.YProperty,
                new DoubleAnimation(4, 0, TimeSpan.FromMilliseconds(150)) { EasingFunction = easing, FillBehavior = FillBehavior.Stop });
        }
        else PageOffset.BeginAnimation(TranslateTransform.YProperty, null);
        if (_initialized)
            Page.BeginAnimation(OpacityProperty, new DoubleAnimation(.72, 1, TimeSpan.FromMilliseconds(125))
                { EasingFunction = easing, FillBehavior = FillBehavior.Stop });
        if (sender == HistoryTab) RefreshHistory();
        View.ScrollToTop();
    }

    internal void RefreshHistory()
    {
        if (HistoryTab.IsChecked != true) return;
        var entries = _library.Items.Select(clip => new { Clip = clip, FilePath = _library.AvailablePath(clip) })
            .Where(entry => entry.FilePath != null)
            .OrderByDescending(entry => entry.Clip.Pending).ThenByDescending(entry => entry.Clip.CreatedUtc)
            .Take(80)
            .Select(entry => new { entry.Clip, entry.FilePath, Format = Path.GetExtension(entry.FilePath!).TrimStart('.').ToUpperInvariant() })
            .ToArray();
        Empty.Visibility = entries.Length == 0 ? Visibility.Visible : Visibility.Collapsed;
        HistoryList.ItemsSource = entries;
    }

    private void CopyClip(object sender, RoutedEventArgs e)
    {
        if (_busy()) { Notify("请先结束正在进行的录音或处理。"); return; }
        _copy((Clip)((Button)sender).Tag);
    }

    internal void BeginBinding()
    {
        if (_busy()) { Notify("当前录音结束后可修改快捷键。"); return; }
        _capturing = true;
        _binding(true);
        _modifier = 0;
        KeyName.Text = "请按键…";
        KeyHint.Foreground = (Brush)FindResource("Accent");
        KeyHint.Visibility = Visibility.Visible;
        KeyHint.Text = "支持组合键和鼠标侧键，按 Esc 取消。";
        _keyTimeout.Stop();
        _keyTimeout.Start();
        BindButton.Focus();
    }

    private void StartBinding(object sender, RoutedEventArgs e)
    {
        if (_capturing) StopBinding();
        else BeginBinding();
    }

    private void StopBinding(string? warning = null)
    {
        if (!_capturing) return;
        _capturing = false;
        _keyTimeout.Stop();
        _binding(false);
        KeyName.Text = _hotkey.DisplayName;
        RefreshHint();
        if (warning != null)
        {
            KeyHint.Visibility = Visibility.Visible;
            KeyHint.Text = warning;
            KeyHint.Foreground = (Brush)FindResource("Warn");
        }
    }

    private void Choose(int vk, Modifiers modifiers)
    {
        var candidate = new Shortcut(vk, modifiers);
        if (candidate.Validate() is { } error) { StopBinding(error); return; }
        try
        {
            if (candidate.IsRegisteredElsewhere()) { StopBinding("快捷键已被其他程序注册，请换一个。"); return; }
            _hotkey = candidate;
            StopBinding();
            Status.Text = $"识别到 {candidate.DisplayName}，保存后生效。";
            Status.Foreground = (Brush)FindResource("Accent");
        }
        catch (Exception ex) { StopBinding("无法检查快捷键。"); Notify(ex.Message); }
    }

    private static int Code(KeyEventArgs e) => KeyInterop.VirtualKeyFromKey(e.Key switch
    {
        Key.System => e.SystemKey, Key.ImeProcessed => e.ImeProcessedKey, Key.DeadCharProcessed => e.DeadCharProcessedKey,
        _ => e.Key
    });

    private void KeyPressed(object sender, KeyEventArgs e)
    {
        if (!_capturing)
        {
            if (e.Key == Key.Escape && !Device.IsDropDownOpen && !Retention.IsDropDownOpen) Close();
            return;
        }
        e.Handled = true;
        if (e.IsRepeat) return;
        int vk = Code(e);
        if (vk == 0x1B) { StopBinding(); return; }
        if (vk is >= 0xA0 and <= 0xA5 or 0x5B or 0x5C)
        {
            _modifier = vk;
            KeyName.Text = new Shortcut(vk, Modifiers.None).DisplayName + " …";
            return;
        }
        Choose(vk, (Modifiers)Keyboard.Modifiers);
    }

    private void KeyReleased(object sender, KeyEventArgs e)
    {
        if (!_capturing) return;
        e.Handled = true;
        int vk = Code(e);
        if (_modifier == vk && vk != 0) Choose(vk, (Modifiers)Keyboard.Modifiers);
    }

    private void MousePressed(object sender, MouseButtonEventArgs e)
    {
        if (!_capturing) return;
        if (e.ChangedButton is MouseButton.XButton1 or MouseButton.XButton2)
        {
            e.Handled = true;
            Choose(e.ChangedButton == MouseButton.XButton1 ? 5 : 6, (Modifiers)Keyboard.Modifiers);
        }
        else if (!BindButton.IsMouseOver) StopBinding();
    }

    private void OnDeactivated(object? sender, EventArgs e)
    {
        StopBinding();
        _binding(false);
    }

    private async void RefreshDevices()
    {
        if (_loadingDevices) return;
        _loadingDevices = true;
        var key = Device.SelectedItem is DeviceRow selected ? selected.Id : _settings.DeviceId;
        try
        {
            var devices = await Task.Run(AudioDevices.List);
            var current = devices.FirstOrDefault(x => x.IsDefault);
            var choices = new List<DeviceRow> { new(null, current == null ? "跟随系统默认" : "系统默认 · " + current.Name) };
            choices.AddRange(devices.Select(x => new DeviceRow(x.Id, x.Name)));
            if (key != null && !choices.Any(x => x.Id == key)) choices.Add(new(key, "原输入设备未连接", true));
            Device.ItemsSource = choices;
            Device.SelectedItem = choices.Single(x => x.Id == key);
            if (devices.Count == 0) Notify("未检测到可用的输入设备，请连接麦克风后刷新。");
        }
        catch (Exception ex) { Notify("输入设备枚举失败。" + ex.Message); }
        finally { _loadingDevices = false; }
    }

    private void Reload(object sender, RoutedEventArgs e) => RefreshDevices();

    private void Browse(object sender, RoutedEventArgs e)
    {
        var dialog = new OpenFolderDialog { Title = "选择录音保存位置", Multiselect = false };
        if (Directory.Exists(Folder.Text)) dialog.InitialDirectory = Folder.Text;
        if (dialog.ShowDialog(this) == true) Folder.Text = dialog.FolderName;
    }

    private void OpenFolder(object sender, RoutedEventArgs e)
    {
        try { DesktopHost.OpenFolder(_settings.Folder); }
        catch (Exception ex) { Notify(ex.Message); }
    }

    private void Apply(object sender, RoutedEventArgs e)
    {
        StopBinding();
        if (_loadingDevices) { Notify("正在读取输入设备，请稍候。"); return; }
        try
        {
            if (Device.SelectedItem is DeviceRow { Missing: true }) { Notify("所选设备未连接，请重新选择。"); return; }
            string path = Environment.ExpandEnvironmentVariables(Folder.Text.Trim());
            if (!Path.IsPathFullyQualified(path)) { Notify("请填写完整的本地保存路径。"); return; }
            var settings = _settings with
            {
                Hotkey = _hotkey, Mode = Hold.IsChecked == true ? TalkMode.Hold : TalkMode.Toggle,
                Format = _formats.Single(entry => entry.Value.IsChecked == true).Key,
                DeviceId = Device.SelectedItem is DeviceRow row ? row.Id : _settings.DeviceId,
                AutoSend = AutoSend.IsChecked == true, Restricted = Restricted.IsChecked == true,
                AllowedApps = AppSettings.ParseApps(AppList.Text),
                Folder = Path.GetFullPath(path), KeepDays = Days[Retention.SelectedIndex]
            };
            if (settings.Validate() is { } error) { Notify(error); return; }
            _save(settings, Startup.IsChecked == true);
            Close();
        }
        catch (Exception ex) { Notify(ex.Message); }
    }

    private void Minimize(object sender, RoutedEventArgs e) => WindowState = WindowState.Minimized;
    private void Dismiss(object sender, RoutedEventArgs e) => Close();

    [DllImport("dwmapi.dll")] private static extern int DwmSetWindowAttribute(nint handle, int attribute, ref int data, int size);
}
