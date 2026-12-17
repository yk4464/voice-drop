using System.Diagnostics;
using Drawing = System.Drawing;
using Forms = System.Windows.Forms;

namespace VoiceDrop;

internal static class Program
{
    private const string Unique = @"Local\VoiceDrop.Windows.2323BF43";
    [STAThread]
    public static int Main(string[] args)
    {
        using var single = new Mutex(true, Unique, out bool owner);
        using var activate = new EventWaitHandle(false, EventResetMode.AutoReset, Unique + ".Show");
        if (!owner)
        {
            if (!args.Contains("--background")) activate.Set();
            return 0;
        }
        try
        {
            Forms.Application.SetHighDpiMode(Forms.HighDpiMode.PerMonitorV2);
            var app = new Application { ShutdownMode = ShutdownMode.OnExplicitShutdown };
            using var host = new DesktopHost(app, activate);
            app.Startup += (_, _) => host.Start(args.Contains("--background"));
            return app.Run();
        }
        catch (Exception ex)
        {
            MessageBox.Show("VoiceDrop 无法继续运行。\n" + ex.Message, "VoiceDrop", MessageBoxButton.OK, MessageBoxImage.Error);
            return 1;
        }
        finally { single.ReleaseMutex(); }
    }
}

internal sealed class DesktopHost : IDisposable
{
    private readonly Application _app;
    private readonly RecordingLibrary _library = new(AppStorage.Root);
    private readonly TalkController _controller;
    private readonly Overlay _overlay;
    private readonly Forms.NotifyIcon _tray;
    private readonly Forms.ContextMenuStrip _menu = new()
    {
        ShowImageMargin = false, ShowCheckMargin = false, Renderer = new TrayRenderer(),
        BackColor = Drawing.Color.FromArgb(34,34,38), ForeColor = Drawing.Color.FromArgb(245,244,243),
        Padding = new Forms.Padding(5, 5, 5, 5)
    };
    private readonly Drawing.Icon _icon;
    private readonly RegisteredWaitHandle _activation;
    private readonly DispatcherTimer _cleanup = new() { Interval = TimeSpan.FromHours(6) };
    private AppSettings _settings = new();
    private SettingsWindow? _settingsWindow;
    private bool _paused;
    private bool _keyCapture;
    private bool _exiting;
    private bool _configured;
    private bool _libraryOk;

    public DesktopHost(Application app, WaitHandle activation)
    {
        _app = app;
        _controller = new TalkController(_library);
        _overlay = new Overlay(_controller.Peak, _controller.Cancel, _controller.Finish);
        _controller.Changed += Feedback;
        _controller.Idle += () =>
        {
            _settingsWindow?.RefreshHistory();
            UpdateTray();
        };
        var resource = Application.GetResourceStream(new Uri("pack://application:,,,/VoiceDrop;component/Assets/VoiceDrop.ico"))!;
        using (resource.Stream)
        using (var icon = new Drawing.Icon(resource.Stream, 32, 32))
            _icon = (Drawing.Icon)icon.Clone();
        _tray = new Forms.NotifyIcon { Icon = _icon, ContextMenuStrip = _menu, Text = "VoiceDrop" };
        _tray.MouseClick += (_, e) => { if (e.Button == Forms.MouseButtons.Left) ShowSettings(); };
        _menu.Opening += (_, e) =>
        {
            BuildMenu();
            e.Cancel = false;
        };
        _activation = ThreadPool.RegisterWaitForSingleObject(activation,
            (_, _) => _app.Dispatcher.BeginInvoke(ShowSettings), null, Timeout.Infinite, false);
        _cleanup.Tick += (_, _) => Cleanup();
    }

    public void Start(bool background)
    {
        string? problem = null;
        bool first = !File.Exists(AppStorage.Config);
        try
        {
            _library.Load();
            _libraryOk = true;
        }
        catch (Exception ex) { problem = "录音列表无法加载，将暂停录音和清理。\n" + ex.Message; }

        try
        {
            if (!first)
            {
                var settings = AppStorage.Load<AppSettings>(AppStorage.Config);
                if (settings.Validate() is { } error) throw new InvalidDataException(error);
                _settings = settings;
            }
            if (_settings.Hotkey.IsRegisteredElsewhere()) throw new InvalidOperationException("快捷键已经被其他程序注册，请重新选择。");
            _controller.Configure(_settings);
            _configured = true;
        }
        catch (Exception ex) { problem = "快捷键已暂停，请检查设置。\n" + ex.Message; }

        _tray.Visible = true;
        UpdateTray();
        if (_libraryOk)
        {
            Cleanup();
            _cleanup.Start();
        }
        if (!background) ShowSettings();
        if (problem != null) Notice(problem);
    }

    private void Notice(string text)
    {
        if (_settingsWindow is { IsVisible: true }) _settingsWindow.Notify(text);
        else _tray.ShowBalloonTip(4500, "VoiceDrop", text, Forms.ToolTipIcon.Warning);
    }

    private void ShowSettings()
    {
        if (_exiting) return;
        if (_settingsWindow != null)
        {
            if (_settingsWindow.WindowState == WindowState.Minimized) _settingsWindow.WindowState = WindowState.Normal;
            _settingsWindow.Activate();
            return;
        }
        var window = new SettingsWindow(_settings, _library, Save, value =>
        {
            _keyCapture = value;
            UpdateTray();
        }, _controller.Retry, () => _controller.Busy);
        _settingsWindow = window;
        window.Closed += (_, _) =>
        {
            _settingsWindow = null;
            _keyCapture = false;
            UpdateTray();
        };
        window.Show();
        window.Activate();
    }

    private void Save(AppSettings settings, bool startup)
    {
        if (_controller.Busy) throw new InvalidOperationException("请在录音处理结束后保存。");
        if (settings.Validate() is { } error) throw new InvalidOperationException(error);
        if (settings.Hotkey.IsRegisteredElsewhere())
            throw new InvalidOperationException($"{settings.Hotkey.DisplayName} 已被其他应用注册。");
        Directory.CreateDirectory(settings.Folder);
        string? oldEntry = LoginStartup.Entry;
        try
        {
            _controller.Configure(settings);
            LoginStartup.Set(startup);
            AppStorage.Save(AppStorage.Config, settings);
        }
        catch
        {
            _controller.Configure(_settings);
            if (LoginStartup.Entry != oldEntry) LoginStartup.Write(oldEntry);
            throw;
        }
        _settings = settings;
        _configured = true;
        _paused = false;
        UpdateTray();
    }

    private void Feedback(Feedback feedback)
    {
        if (_exiting) return;
        _overlay.Present(feedback);
        _tray.Text = feedback.Phase is Phase.Starting or Phase.Recording ? "VoiceDrop  ·  录音中，Esc 取消" : NormalText();
        if (feedback.Phase == Phase.Error && _controller.LastError is { } error) _settingsWindow?.Notify(error);
    }

    private string NormalText() => !_controller.Enabled ? "VoiceDrop  ·  快捷键已暂停" :
        $"VoiceDrop  ·  {_settings.Hotkey.DisplayName}  ·  {(_settings.Mode == TalkMode.Hold ? "按住说话" : "单击切换")}";

    private void UpdateTray()
    {
        _controller.Enabled = _libraryOk && _configured && !_paused && (!_keyCapture || _controller.Recording) && !_exiting;
        if (!_controller.Recording) _tray.Text = NormalText();
    }

    private void BuildMenu()
    {
        while (_menu.Items.Count > 0) _menu.Items[0].Dispose();
        void Add(string title, Action action, bool enabled = true)
        {
            var item = new Forms.ToolStripMenuItem(title)
            {
                Enabled = enabled, ForeColor = _menu.ForeColor,
                Padding = new Forms.Padding(10, 6, 15, 6), TextAlign = Drawing.ContentAlignment.MiddleLeft
            };
            item.Click += (_, _) =>
            {
                try { action(); }
                catch (Exception ex) { Notice(ex.Message); }
            };
            _menu.Items.Add(item);
        }

        Add("打开设置", ShowSettings);
        if (_controller.Recording)
        {
            Add("结束录音", _controller.Finish);
            Add("取消录音", _controller.Cancel);
        }
        else
        {
            Add(_paused ? "恢复快捷键" : "暂停快捷键", () => { _paused = !_paused; UpdateTray(); },
                !_controller.Busy && _configured && _libraryOk);
        }
        _menu.Items.Add(new Forms.ToolStripSeparator());
        var last = _library.Items.FirstOrDefault();
        Add(last?.Pending == true ? "重试复制上条录音" : "复制上条录音",
            () => _controller.Retry(last!), last != null && !_controller.Busy);
        Add("打开录音文件夹", () => OpenFolder(_settings.Folder));
        if (_controller.LastError is { } problem)
            Add("查看上次错误", () => MessageBox.Show(problem, "VoiceDrop", MessageBoxButton.OK, MessageBoxImage.Warning));
        _menu.Items.Add(new Forms.ToolStripSeparator());
        Add("退出 VoiceDrop", Exit);
    }

    internal static void OpenFolder(string folder)
    {
        Directory.CreateDirectory(folder);
        Process.Start(new ProcessStartInfo(folder) { UseShellExecute = true });
    }

    private async void Exit()
    {
        if (_exiting) return;
        _exiting = true;
        _cleanup.Stop();
        await _controller.Shutdown();
        _app.Shutdown();
    }

    private void Cleanup()
    {
        if (_controller.Busy || !_libraryOk || !_configured || _settings.KeepDays == 0) return;
        try
        {
            _library.Cleanup(_settings.KeepDays, DateTime.UtcNow);
            _settingsWindow?.RefreshHistory();
        }
        catch (Exception ex) { Notice("录音清理未完成。\n" + ex.Message); }
    }

    public void Dispose()
    {
        _activation.Unregister(null);
        _tray.Visible = false;
        _tray.Dispose();
        _menu.Dispose();
        _icon.Dispose();
        _controller.Dispose();
        _cleanup.Stop();
    }
}
