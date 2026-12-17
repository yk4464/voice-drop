using System.Diagnostics;
using System.Runtime.InteropServices;

namespace VoiceDrop;

internal enum Phase { Starting, Recording, Processing, Attached, Success, Cancel, Warning, Error }
internal readonly record struct Feedback(Phase Phase, string Message, nint Anchor);

internal sealed class TalkController(RecordingLibrary library) : IDisposable
{
    private readonly HotkeyListener _keys = new();
    private AppSettings _settings = new();
    private TaskCompletionSource? _finish;
    private bool _interrupted;
    private bool _processing;
    private CancellationTokenSource? _cancel;
    private float _level;
    private nint _anchor;
    private Task _work = Task.CompletedTask;

    public event Action<Feedback>? Changed;
    public event Action? Idle;
    public bool Busy => _finish != null || _processing;
    public bool Recording => _finish != null && !_processing;
    public bool Enabled { get => _keys.Enabled; set => _keys.Enabled = value; }
    public float Peak() => Interlocked.Exchange(ref _level, 0);
    public string? LastError { get; private set; }

    public void Configure(AppSettings settings)
    {
        if (Busy) throw new InvalidOperationException("请先结束当前录音。");
        _keys.Configure(settings.Hotkey, hwnd => Recording || (!_processing && settings.Allows(hwnd)));
        _keys.Pressed -= Press;
        _keys.Pressed += Press;
        _keys.Released -= Release;
        _keys.Released += Release;
        _keys.Cancelled -= Cancel;
        _keys.Cancelled += Cancel;
        _keys.Interrupted -= Interrupt;
        _keys.Interrupted += Interrupt;
        _settings = settings;
    }

    private void Press(nint hwnd)
    {
        if (_processing || !Enabled) return;
        if (_finish != null)
        {
            if (_settings.Mode == TalkMode.Toggle) Finish();
            return;
        }
        _anchor = hwnd;
        LastError = null;
        _interrupted = false;
        _finish = new(TaskCreationOptions.RunContinuationsAsynchronously);
        _cancel = new CancellationTokenSource();
        _keys.ListenForEscape = true;
        _work = Record(_finish, _cancel.Token);
    }

    private void Release()
    {
        if (_settings.Mode == TalkMode.Hold) Finish();
    }

    public void Finish() => _finish?.TrySetResult();

    public void Cancel()
    {
        if (_processing) return;
        _cancel?.Cancel();
        Finish();
    }

    private void Interrupt()
    {
        _interrupted = true;
        Finish();
    }

    public async Task Shutdown()
    {
        Enabled = false;
        Interrupt();
        await _work;
    }

    private async Task Record(TaskCompletionSource finish, CancellationToken token)
    {
        var started = Stopwatch.StartNew();
        var target = WindowTarget.Read(_anchor);
        using var guard = new FocusGuard(target);
        var focusTask = AttachmentDelivery.CaptureAsync(target);
        Clip? clip = null;
        string? source = null;
        try
        {
            clip = library.New(_settings);
            source = library.Source(clip);
            Interlocked.Exchange(ref _level, 0);
            var delayHint = Task.Delay(240, token);
            var hasPacket = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
            float max = 0;
            TimeSpan spoken, duration;
            await using (var mic = new MicrophoneRecorder())
            {
                mic.Level += level =>
                {
                    max = Math.Max(max, level);
                    if (level > Volatile.Read(ref _level)) Volatile.Write(ref _level, level);
                    hasPacket.TrySetResult();
                };
                mic.Failed += _ => finish.TrySetResult();
                var start = mic.StartAsync(_settings.DeviceId, source, token);
                if (await Task.WhenAny(start, delayHint) == delayHint && !finish.Task.IsCompleted)
                    Show(Phase.Starting, "正在打开麦克风");
                await start;
                if (await Task.WhenAny(hasPacket.Task, finish.Task) == hasPacket.Task && !finish.Task.IsCompleted)
                    Show(Phase.Recording, "正在录音");
                await finish.Task;
                spoken = started.Elapsed;
                if (!_interrupted && !token.IsCancellationRequested && spoken.TotalMilliseconds >= 350)
                    await Task.Delay(200, token);
                duration = await mic.StopAsync();
            }

            token.ThrowIfCancellationRequested();
            if (spoken.TotalMilliseconds < 350 || duration.TotalMilliseconds < 300)
            {
                File.Delete(source);
                Show(Phase.Cancel, "录音太短，已忽略");
                return;
            }

            _processing = true;
            _keys.ListenForEscape = false;
            Show(Phase.Processing, "正在整理录音");
            library.Track(clip);
            clip = await library.PrepareAsync(clip, token);
            if (_interrupted || max < 0.0001f)
            {
                Show(Phase.Warning, _interrupted ? "录音已保留，可从托盘复制" : "没有检测到声音，已保留录音");
                return;
            }
            var focus = await focusTask;
            var result = await AttachmentDelivery.DeliverAsync(clip.File, focus, _settings.AutoSend,
                () => guard.Current && !_interrupted, cancellation: token);
            bool success = result.Status is DeliveryStatus.Copied or DeliveryStatus.Attached or DeliveryStatus.Submitted;
            if (success) library.Complete(clip);
            var phase = result.Status switch
            {
                DeliveryStatus.Attached when _settings.AutoSend => Phase.Warning,
                DeliveryStatus.Attached or DeliveryStatus.Submitted => Phase.Attached,
                DeliveryStatus.Copied => Phase.Success,
                _ => Phase.Warning
            };
            Show(phase, result.Message);
        }
        catch (OperationCanceledException) when (token.IsCancellationRequested)
        {
            try
            {
                if (source != null) File.Delete(source);
                Show(Phase.Cancel, "录音已取消");
            }
            catch (Exception ex) { Fail(ex, "已取消，临时文件清理失败"); }
        }
        catch (Exception ex)
        {
            bool saved = false;
            try
            {
                if (clip != null && library.AvailablePath(clip) is { } path)
                {
                    if (new FileInfo(path).Length > 44)
                    {
                        saved = true;
                        if (!library.Items.Any(x => x.Id == clip.Id)) library.Track(clip);
                    }
                    else if (path == source) File.Delete(path);
                }
            }
            catch (Exception secondary) { ex = new AggregateException(ex, secondary); }
            Fail(ex, saved ? "录音已保留，请在托盘重试" : Explain(ex));
        }
        finally
        {
            _keys.ListenForEscape = false;
            _finish = null;
            _cancel?.Dispose();
            _cancel = null;
            _processing = false;
            Idle?.Invoke();
        }
    }

    public void Retry(Clip clip)
    {
        if (Busy) return;
        _processing = true;
        LastError = null;
        _anchor = WindowTarget.Foreground;
        _work = CopyAgain(clip);
    }

    private async Task CopyAgain(Clip clip)
    {
        try
        {
            Show(Phase.Processing, "正在准备文件");
            var ready = await library.PrepareAsync(clip, CancellationToken.None);
            var result = await AttachmentDelivery.DeliverAsync(ready.File, null, false);
            if (result.Status == DeliveryStatus.Copied) library.Complete(ready);
            Show(Phase.Success, result.Message);
        }
        catch (Exception ex) { Fail(ex, "复制失败，请检查文件或目录"); }
        finally
        {
            _processing = false;
            Idle?.Invoke();
        }
    }

    private static string Explain(Exception ex) => ex switch
    {
        UnauthorizedAccessException or COMException { HResult: unchecked((int)0x80070005) } => "请检查麦克风或目录权限",
        COMException => "无法使用麦克风，请检查设备",
        IOException => "录音中断，请检查设备和磁盘",
        _ => "录音失败，请在托盘查看详情"
    };

    private void Fail(Exception exception, string message)
    {
        LastError = exception.Message;
        Show(Phase.Error, message);
    }

    private void Show(Phase phase, string message) => Changed?.Invoke(new Feedback(phase, message, _anchor));
    public void Dispose() => _keys.Dispose();
}
