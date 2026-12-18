using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Runtime.InteropServices;
using System.Threading;
using System.Threading.Tasks;
using System.Windows;
using System.Windows.Automation;
using Window = System.Windows.Window;
using Condition = System.Windows.Automation.Condition;
using System.Windows.Controls;
using System.Windows.Controls.Primitives;
using System.Windows.Media;
using System.Windows.Media.Imaging;
using System.Windows.Threading;
using VoiceDrop.Audio;
using VoiceDrop.Delivery;
using VoiceDrop.Input;

namespace VoiceDrop.Desktop.Tests;

internal static class Program
{
    private static int _checks;

    [STAThread]
    private static int Main(string[] args)
    {
        System.Windows.Forms.Application.SetHighDpiMode(System.Windows.Forms.HighDpiMode.PerMonitorV2);
        var app = new Application { ShutdownMode = ShutdownMode.OnExplicitShutdown };
        int result = 1;
        app.Startup += async (_, _) =>
        {
            string folder = Path.Combine(Path.GetTempPath(), "VoiceDrop-Tests-" + Guid.NewGuid().ToString("N"));
            Directory.CreateDirectory(folder);
            try
            {
                if (args is ["--frames", var pcm, var frameFolder])
                {
                    Preview(pcm, frameFolder);
                }
                else if (args is ["--codex-paste"])
                {
                    await CheckAttachment(folder);
                }
                else
                {
                    var library = new RecordingLibrary(folder);
                    library.Load();
                    await Storage(folder, library);
                    Hook();
                    Motion();
                    string? images = args is ["--render", var destination] ? Path.GetFullPath(destination) : null;
                    if (args.Length > 0 && images == null) throw new ArgumentException("不支持的测试选项。");
                    if (images != null) Directory.CreateDirectory(images);
                    await Windows(library, images);
                }
                Console.WriteLine($"通过 {_checks} 项检查，未打开麦克风。");
                result = 0;
            }
            catch (Exception ex) { Console.Error.WriteLine(ex); }
            finally
            {
                Directory.Delete(folder, true);
                app.Shutdown();
            }
        };
        app.Run();
        return result;
    }

    private static void Motion()
    {
        foreach (int hz in new[] { 60, 90, 120, 144, 240 })
        {
            var pill = new VoicePill();
            pill.Present(Phase.Recording, "", 0);
            double max = 0, widthAtHalf = 0;
            for (int frame = 0; frame < hz; frame++)
            {
                pill.Step((double)frame / hz, 0);
                max = Math.Max(max, pill.BodyWidth);
                if (frame == hz / 2) widthAtHalf = pill.BodyWidth;
            }
            bool animate = SystemParameters.ClientAreaAnimation;
            Check((animate ? max > 158 && max < 164 : max == 154) && Math.Abs(widthAtHalf - 154) < .5, "回弹位置不稳定");
            Console.WriteLine($"{hz} Hz 峰宽 {max:F1}，0.5 秒宽度 {widthAtHalf:F2}。");
            pill.SetHovered(true);
            for (int f = 0; f < hz / 2; f++) pill.Step(1 + (double)f / hz, 0);
            Check(Math.Abs(pill.BodyWidth - 154) < .5 && Math.Abs(pill.BodyHeight - 36) < .5 &&
                Math.Abs(pill.FinishOffset.X - 98) < .5, "展开时主体变形或按钮位置不稳定");
            pill.SetHovered(false);
            pill.Step(1.52, 0);
            double reversing = pill.FinishOffset.X;
            pill.SetHovered(true);
            pill.Step(1.53, 0);
            Check(!animate || Math.Abs(pill.FinishOffset.X - reversing) < 5, "快速移入时发生跳变");
            pill.SetHovered(false);
            for (int f = 0; f < hz / 2; f++) pill.Step(1.54 + (double)f / hz, 0);
            Check(Math.Abs(pill.BodyWidth - 154) < .5 && pill.Actions.Opacity == 0 &&
                !pill.Actions.IsHitTestVisible, "鼠标移出未恢复");
            pill.Present(Phase.Attached, "", 2.1);
            for (int f = 0; f < hz / 4; f++) pill.Step(2.1 + (double)f / hz, 0);
            Check(!pill.VisibleNow && !pill.InMotion, "退出动画未结束");
        }
    }

    private static void Preview(string pcmPath, string folder)
    {
        byte[] samples = File.ReadAllBytes(pcmPath);
        if (samples.Length < 96000 || samples.Length > 96000 * 30 || samples.Length % 2 != 0)
            throw new InvalidDataException("需要 1—30 秒、单声道 48 kHz 16 位 PCM 音频。");
        Directory.CreateDirectory(folder);
        var pill = new VoicePill();
        var host = new Grid
        {
            Background = new SolidColorBrush(Color.FromRgb(219, 217, 213)),
            Width = 334, Height = 114, Children = { pill }
        };
        host.Measure(new Size(host.Width, host.Height));
        host.Arrange(new Rect(0, 0, host.Width, host.Height));
        host.UpdateLayout();
        const int hz = 60, perFrame = 48000 / hz, start = 20;
        int end = start + (int)Math.Ceiling(samples.Length / 2d / perFrame);
        for (int frame = 0; frame <= end + 55; frame++)
        {
            double time = (double)frame / hz;
            if (frame == start - 8) pill.Present(Phase.Recording, "", time);
            if (frame == start + 32) pill.SetHovered(true);
            if (frame == start + 100) pill.SetHovered(false);
            if (frame == end - 44) pill.SetHovered(true);
            if (frame == end) pill.Present(Phase.Processing, "", time);
            if (frame == end + 12) pill.Present(Phase.Attached, "", time);
            int peak = 0;
            int pos = (frame - start) * 2 * perFrame;
            if (pos >= 0)
                for (int k = pos; k < Math.Min(samples.Length, pos + 2 * perFrame); k += 2)
                    peak = Math.Max(peak, Math.Abs((int)BitConverter.ToInt16(samples, k)));
            pill.Step(time, peak / 32768f);
            pill.UpdateLayout();
            Capture(host, folder, $"frame-{frame:D4}", 192);
        }
        Check(!pill.VisibleNow, "退出动画未结束");
    }

    private static void Check(bool condition, string message)
    {
        if (!condition) throw new InvalidOperationException(message);
        _checks++;
    }

    private static async Task Storage(string temp, RecordingLibrary library)
    {
        var initial = new AppSettings();
        Check(initial is { AutoSend: false, Mode: TalkMode.Hold, Restricted: false, Format: AudioFormat.M4a, KeepDays: 7 },
            "默认交互无效");
        Check(initial.Validate() == null && initial.Hotkey.Key == 0x5D && initial.Hotkey.DisplayName == "菜单键", "默认键无效");
        Check((initial with { Folder = @"\\server\remote" }).Validate() != null, "不应写入远程共享");
        Check((initial with { KeepDays = -1 }).Validate() != null, "非法清理周期");
        var options = initial with
        {
            Folder = Path.Combine(temp, "音频 测试"),
            Mode = TalkMode.Toggle,
            Restricted = true,
            AllowedApps = AppSettings.ParseApps("Codex, a.exe，A.exe; b.exe"),
            Hotkey = new Shortcut(5, Modifiers.Alt)
        };
        var config = Path.Combine(temp, "保存.json");
        AppStorage.Save(config, initial);
        AppStorage.Save(config, options);
        AppSettings read = AppStorage.Load<AppSettings>(config);
        Check(read.AllowedApps.SequenceEqual(new[] { "Codex", "a.exe", "b.exe" }) && read.Hotkey == options.Hotkey
            && read.Mode == TalkMode.Toggle && read.Folder == options.Folder && read.Validate() == null, "配置写入后不一致");
        var dates = new List<Clip>();
        foreach (int age in new[] { 10, 8, 2, 9 })
        {
            var clip = library.New(options) with { CreatedUtc = DateTime.UtcNow.AddDays(-age) };
            string source = library.Source(clip);
            Tone(source);
            library.Track(clip);
            var ready = await library.PrepareAsync(clip, CancellationToken.None);
            Check(ready.Size > 1000 && File.Exists(ready.File) && !File.Exists(source), "音频未正确转存");
            if (age != 8) library.Complete(ready);
            if (age == 9) File.AppendAllText(ready.File, "x");
            dates.Add(ready);
        }
        var abandoned = library.New(options);
        Tone(library.Source(abandoned));
        string external = Path.Combine(options.Folder, "外部录音.wav");
        Tone(external);
        File.SetLastWriteTimeUtc(external, DateTime.UtcNow.AddDays(-90));
        library.Load();
        Check(library.Items.Count == 5 && library.Items.Any(x => x.Pending && x.Id == abandoned.Id), "未识别未完成的录音");
        library.Cleanup(0, DateTime.UtcNow);
        Check(File.Exists(dates[0].File), "禁用清理后仍在删除");
        library.Cleanup(7, DateTime.UtcNow);
        Check(!File.Exists(dates[0].File), "过期文件未清理");
        Check(dates.Skip(1).All(x => File.Exists(x.File)) && File.Exists(external), "误删了待重试、近期、已修改或外部文件");
        bool rejected = false;
        try { await library.PrepareAsync(dates[3], CancellationToken.None); }
        catch (IOException) { rejected = true; }
        Check(rejected, "拒绝复制发生变化的文件");

        AppStorage.Save(config, options with { Format = AudioFormat.Ogg });
        var opus = library.New(AppStorage.Load<AppSettings>(config));
        Tone(library.Source(opus));
        library.Track(opus);
        library.Load();
        var pending = library.Items.Single(x => x.Id == opus.Id);
        Check(pending is { Format: AudioFormat.Ogg, Pending: true } && library.AvailablePath(pending) == library.Source(opus),
            "重载后未保留待编码的 Opus 录音");
        var encoded = await library.PrepareAsync(pending, CancellationToken.None);
        Check(Path.GetExtension(encoded.File) == ".ogg" && encoded.Size > 0 && File.Exists(encoded.File)
            && !File.Exists(library.Source(opus)), "Opus 录音未正确转存");
        library.Load();
        var retry = await library.PrepareAsync(library.Items.Single(x => x.Id == opus.Id), CancellationToken.None);
        Check(retry == encoded, "重试时未复用原有的 Ogg 文件");
        library.Complete(retry);
        library.Load();
        Check(library.Items.Single(x => x.Id == opus.Id) == (encoded with { Pending = false }), "Opus 录音完成状态未保留");
        Console.WriteLine("配置持久化、恢复、过期清理、外部文件保护和 Opus 重试通过");
    }

    private static void Hook()
    {
        using var listener = new HotkeyListener { Enabled = false };
        var key = new AppSettings().Hotkey;
        Console.WriteLine($"当前默认键={key.DisplayName}，检测到已注册冲突={key.IsRegisteredElsewhere()}");
        listener.Configure(new Shortcut(0x77, Modifiers.None), _ => false);
        listener.Configure(new Shortcut(5, Modifiers.Alt), _ => false);
        listener.Configure(new Shortcut(0x5D, Modifiers.None), _ => false);
        Check(!listener.Enabled, "检查时不应启用热键");
        Console.WriteLine("键盘与鼠标侧键监听成功安装、切换并释放");
    }

    private static T Element<T>(Window window, string name) where T : FrameworkElement =>
        window.FindName(name) as T ?? throw new Exception($"找不到 {name}");

    private static async Task Windows(RecordingLibrary library, string? images)
    {
        bool binding = false;
        AppSettings? saved = null;
        async Task<SettingsWindow> ShowSettings(AppSettings settings)
        {
            var dialog = new SettingsWindow(settings, library, (s, _) => saved = s, x => binding = x,
                _ => throw new Exception("不应触发真实复制"))
            {
                WindowStartupLocation = WindowStartupLocation.Manual,
                Left = -14000, Top = -14000, ShowActivated = false, ShowInTaskbar = false
            };
            dialog.Show();
            var device = Element<ComboBox>(dialog, "Device");
            for (int i = 0; i < 60 && device.Items.Count == 0; i++) await Task.Delay(50);
            await Layout(dialog);
            Check(device.Items.Count >= 1, "输入设备未加载");
            Check(WindowTarget.Foreground != new System.Windows.Interop.WindowInteropHelper(dialog).Handle, "后台窗口抢占焦点");
            return dialog;
        }

        var original = WindowTarget.Foreground;
        var picker = await ShowSettings(new AppSettings());
        Check(Element<RadioButton>(picker, "M4a").IsChecked == true, "默认格式应为 M4A");
        Element<RadioButton>(picker, "Ogg").IsChecked = true;
        Element<Button>(picker, "ApplyButton").RaiseEvent(new RoutedEventArgs(ButtonBase.ClickEvent));
        Check(!picker.IsVisible && saved?.Format == AudioFormat.Ogg, "选择 Opus 后未保存格式");
        var window = await ShowSettings(saved!);
        saved = null;
        Check(Element<RadioButton>(window, "Ogg").IsChecked == true, "重新打开设置时未选中 Opus");
        foreach (string tab in new[] { "RecordTab", "DeliveryTab", "HistoryTab" })
        {
            Element<RadioButton>(window, tab).IsChecked = true;
            await Task.Delay(230);
            await Layout(window);
            var scroll = Element<ScrollViewer>(window, "View");
            Console.WriteLine($"{tab} 视口={scroll.ViewportWidth:0}×{scroll.ViewportHeight:0} 内容高度={scroll.ExtentHeight:0}");
            Check(scroll.ExtentWidth - scroll.ViewportWidth < 1, "设置页超宽");
            if (tab != "HistoryTab") Check(scroll.ScrollableHeight == 0, $"常用设置需要滚动 {tab}");
            if (images != null) Capture((FrameworkElement)window.Content, images, tab);
        }
        Element<RadioButton>(window, "RecordTab").IsChecked = true;
        Element<RadioButton>(window, "Toggle").IsChecked = true;
        Element<RadioButton>(window, "Mp3").IsChecked = true;
        Element<RadioButton>(window, "DeliveryTab").IsChecked = true;
        Element<RadioButton>(window, "Restricted").IsChecked = true;
        await Task.Delay(230);
        await Layout(window);
        Check(Element<TextBox>(window, "AppList").IsVisible, "指定应用输入框未显示");
        if (images != null) Capture((FrameworkElement)window.Content, images, "Restricted", 144);
        Check(!binding && saved == null, "切换面板不应隐式保存");
        Check(Element<ScrollViewer>(window, "View").ScrollableHeight <= 1, "指定应用设置需要额外滚动");
        Element<TextBox>(window, "AppList").Text = "Codex，notepad.exe";
        var autoSend = Element<CheckBox>(window, "AutoSend");
        var togglePeer = new System.Windows.Automation.Peers.CheckBoxAutomationPeer(autoSend);
        ((System.Windows.Automation.Provider.IToggleProvider)togglePeer).Toggle();
        await Layout(window);
        Check(autoSend.IsChecked == true, "点击自动发送开关未切换");
        Element<ComboBox>(window, "Retention").SelectedIndex = 4;
        Element<Button>(window, "ApplyButton").RaiseEvent(new RoutedEventArgs(ButtonBase.ClickEvent));
        Check(!window.IsVisible && saved is { Mode: TalkMode.Toggle, Format: AudioFormat.Mp3, Restricted: true,
            KeepDays: 30, AutoSend: true } && saved.AllowedApps.SequenceEqual(new[] { "Codex", "notepad.exe" }),
            "设置界面没有正确收集配置");
        await Meter(images, original);
    }

    private static async Task Layout(Window window)
    {
        window.UpdateLayout();
        await window.Dispatcher.InvokeAsync(() => { }, DispatcherPriority.ContextIdle);
    }

    private static async Task Meter(string? images, nint original)
    {
        int canceled = 0, finished = 0;
        var pointer = new Point(-100000, -100000);
        var overlay = new Overlay(() => .1f, () => canceled++, () => finished++, () => pointer);
        var pill = (VoicePill)overlay.Content;
        Point At(double x, double y = 0) => pill.PointToScreen(new Point(pill.Width / 2 + x, pill.Height / 2 + y));
        var before = WindowTarget.Foreground;
        overlay.Present(new(Phase.Recording, "正在录音", original));
        await Task.Delay(images == null ? 450 : 1240);
        Check(overlay.IsVisible && before != new System.Windows.Interop.WindowInteropHelper(overlay).Handle, "悬浮窗未出现");
        Check(WindowTarget.Foreground != new System.Windows.Interop.WindowInteropHelper(overlay).Handle, "悬浮窗抢占焦点");
        if (images != null) Capture((FrameworkElement)overlay.Content, images, "Recording", 192);
        var hwnd = new System.Windows.Interop.WindowInteropHelper(overlay).Handle;
        nint Hit(double x, double y = 0)
        {
            Point p = At(x, y);
            return SendMessageW(hwnd, 0x84, 0, ((int)p.X & 0xffff) | ((int)p.Y << 16));
        }
        Check(Hit(0) == 1 && Hit(155) == -1 && SendMessageW(hwnd, 0x21, 0, 0) == 3, "悬浮窗命中或激活规则错误");
        Check((GetWindowLongPtrW(hwnd, -20) & 0x08000020) == 0x08000000, "录音时需要可点击且不激活");
        Check(!pill.Actions.IsHitTestVisible && Hit(98) == -1, "远离录音条时不应有隐藏按钮拦截点击");
        pointer = At(98, -28);
        await Task.Delay(360);
        await Layout(overlay);
        Check(pill.Actions.IsHitTestVisible && Hit(98, -28) == -1, "直接靠近右侧时应展开，周边空白仍可穿透");
        Check(finished == 0 && canceled == 0, "靠近按钮不应触发录音操作");
        pointer = At(98, -38);
        await Task.Delay(120);
        Check(pill.Actions.IsHitTestVisible, "在展开边界附近轻微移动不应收起");
        pointer = At(150);
        await Task.Delay(320);
        Check(pill.Actions.Opacity == 0 && !pill.Actions.IsHitTestVisible, "移远后按钮未收起");
        pointer = At(98);
        await Task.Delay(320);
        Check(pill.Actions.IsHitTestVisible, "直接移到完成按钮位置应展开");
        if (images != null) Capture(pill, images, "Hover", 192);
        foreach (var button in new[] { pill.CancelButton, pill.FinishButton })
        {
            double dx = button == pill.CancelButton ? -98 : 98;
            Point center = button.TranslatePoint(new Point(button.ActualWidth / 2, button.ActualHeight / 2), pill);
            Check(Hit(dx) == 1 && Math.Abs(center.X - pill.Width / 2 - dx) < 1 && button.IsHitTestVisible &&
                pill.InputHitTest(center) is DependencyObject hit && button.IsAncestorOf(hit), "录音按钮位置或点击范围错误");
        }
        Check(Hit(-81) == 1 && Hit(81) == 1, "按钮和录音条之间不应中断悬停");
        void Click(Button button) => button.RaiseEvent(new RoutedEventArgs(ButtonBase.ClickEvent));
        Click(pill.FinishButton);
        Click(pill.CancelButton);
        Check(finished == 1 && canceled == 0, "完成后重复触发录音操作");
        overlay.Present(new(Phase.Processing, "正在整理录音", original));
        Check(Hit(0) == -1 && (GetWindowLongPtrW(hwnd, -20) & 0x20) != 0, "处理中应恢复穿透");
        await Task.Delay(110);
        overlay.Present(new(Phase.Attached, "", original));
        await Task.Delay(380);
        Check(!overlay.IsVisible, "自动附加成功后应静默收起");
        overlay.Present(new(Phase.Success, "文件已复制", original));
        await Task.Delay(220);
        if (images != null) Capture((FrameworkElement)overlay.Content, images, "Copied", 192);
        await Task.Delay(1250);
        Check(!overlay.IsVisible, "悬浮窗没有自动消失");
        overlay.Present(new(Phase.Recording, "", original));
        pointer = At(-98);
        await Task.Delay(350);
        Check(pill.Actions.IsHitTestVisible && Hit(-98) == 1, "直接停在取消按钮位置应展开");
        Click(pill.CancelButton);
        Click(pill.FinishButton);
        Check(finished == 1 && canceled == 1, "取消后重复触发录音操作");
        Check(WindowTarget.Foreground != hwnd, "按钮抢占焦点");
        overlay.Close();
        Console.WriteLine($"设置渲染、切页、悬浮窗进出通过，前台窗口全程未切换={before == WindowTarget.Foreground}");
    }

    [DllImport("user32.dll")] private static extern nint SendMessageW(nint hwnd, int message, nint w, nint l);
    [DllImport("user32.dll")] private static extern nint GetWindowLongPtrW(nint hwnd, int index);

    private static void Capture(FrameworkElement visual, string folder, string name, int dpi = 96)
    {
        var image = new RenderTargetBitmap((int)Math.Ceiling(visual.ActualWidth * dpi / 96),
            (int)Math.Ceiling(visual.ActualHeight * dpi / 96), dpi, dpi, PixelFormats.Pbgra32);
        image.Render(visual);
        var png = new PngBitmapEncoder();
        png.Frames.Add(BitmapFrame.Create(image));
        using var stream = File.Create(Path.Combine(folder, name + ".png"));
        png.Save(stream);
    }

    private static void Tone(string file)
    {
        const int samples = 48000;
        using var writer = new BinaryWriter(File.Create(file));
        writer.Write("RIFF"u8); writer.Write(36 + 2 * samples); writer.Write("WAVEfmt "u8); writer.Write(16);
        writer.Write((ushort)1); writer.Write((ushort)1); writer.Write(48000); writer.Write(96000);
        writer.Write((ushort)2); writer.Write((ushort)16); writer.Write("data"u8); writer.Write(2 * samples);
        for (int i = 0; i < samples; i++) writer.Write((short)(6000 * Math.Sin(i * 2 * Math.PI * 440 / 48000)));
    }

    private static async Task CheckAttachment(string folder)
    {
        var audio = Path.Combine(folder, $"VoiceDrop-Test-{Guid.NewGuid():N}.m4a");
        string source = Path.ChangeExtension(audio, ".wav");
        Tone(source);
        await AudioEncoder.EncodeAsync(source, audio, AudioFormat.M4a, CancellationToken.None);
        var target = WindowTarget.Read(WindowTarget.Foreground);
        using var guard = new FocusGuard(target);
        var focus = await guard.CaptureAsync();
        Check(focus is { Empty: true, HasSelection: false } && guard.Current, "请先聚焦空白 Codex 主对话框");
        await Task.Delay(700);
        Console.WriteLine($"粘贴前焦点连续={guard.Current}");
        var result = await AttachmentDelivery.DeliverAsync(audio, focus, false, () => guard.Current, true);
        Console.WriteLine($"结果={result.Status} 剪贴板恢复={result.ClipboardRestored} 焦点连续={guard.Current}");
        Check(result.Status == DeliveryStatus.Attached, "未能确认测试附件");
        var after = await Task.Run(() => CodexComposer.Read(target, Path.GetFileName(audio)));
        if (after?.RemoveButton != null && focus!.Matches(after.Focus) && guard.Current)
        {
            var remove = (InvokePattern)after.RemoveButton.GetCurrentPattern(InvokePattern.Pattern);
            remove.Invoke();
            await Task.Delay(600);
        }
        Check(result.ClipboardRestored, "没有恢复剪贴板");
    }
}
