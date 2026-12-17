using System.Diagnostics;
using System.Runtime.InteropServices;
using static VoiceDrop.Audio.CoreAudio;

namespace VoiceDrop.Audio;

public sealed class MicrophoneRecorder : IAsyncDisposable
{
    private sealed class Session(CancellationToken token)
    {
        public readonly CancellationTokenSource Stop = CancellationTokenSource.CreateLinkedTokenSource(token);
        public readonly TaskCompletionSource Started = new(TaskCreationOptions.RunContinuationsAsynchronously);
        public readonly TaskCompletionSource<TimeSpan> Finished = new(TaskCreationOptions.RunContinuationsAsynchronously);
    }

    private readonly object _gate = new();
    private Session? _session;
    private bool _disposed;

    public event Action<float>? Level;
    public event Action<Exception>? Failed;

    public Task StartAsync(string? deviceId, string waveFile, CancellationToken token)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(waveFile);
        lock (_gate)
        {
            ObjectDisposedException.ThrowIf(_disposed, this);
            if (_session is { Finished.Task.IsCompleted: false })
                throw new InvalidOperationException("录音尚未结束。");
            if (token.IsCancellationRequested)
                return Task.FromCanceled(token);

            var session = new Session(token);
            _session = session;
            // WASAPI 要求缓冲区的获取和释放在同一线程，不能在循环中跨线程续跑。
            _ = Task.Factory.StartNew(() => Run(session, deviceId, waveFile),
                CancellationToken.None, TaskCreationOptions.LongRunning, TaskScheduler.Default);
            return session.Started.Task;
        }
    }

    public Task<TimeSpan> StopAsync()
    {
        lock (_gate)
        {
            if (_session is null)
                return Task.FromResult(TimeSpan.Zero);
            if (!_session.Finished.Task.IsCompleted)
                _session.Stop.Cancel();
            return _session.Finished.Task;
        }
    }

    public ValueTask DisposeAsync()
    {
        lock (_gate)
        {
            _disposed = true;
            if (_session is null || _session.Finished.Task.IsCompleted)
                return ValueTask.CompletedTask;
            _session.Stop.Cancel();
            return new ValueTask(_session.Finished.Task);
        }
    }

    private void Run(Session session, string? deviceId, string path)
    {
        TimeSpan duration = TimeSpan.Zero;
        Exception? failure = null;
        try
        {
            duration = CaptureToFile(session, deviceId, path);
        }
        catch (Exception ex)
        {
            failure = ex;
        }

        lock (_gate)
        {
            session.Stop.Dispose();
            if (failure is null)
            {
                session.Finished.SetResult(duration);
                return;
            }
            if (!session.Started.Task.IsCompleted)
            {
                // 启动失败只通过 StartAsync 报告，避免主控收到两次同一错误。
                session.Finished.SetResult(TimeSpan.Zero);
                if (failure is OperationCanceledException canceled)
                    session.Started.SetCanceled(canceled.CancellationToken);
                else
                    session.Started.SetException(failure);
                return;
            }
            session.Finished.SetException(failure);
        }
        Failed?.Invoke(failure);
    }

    private TimeSpan CaptureToFile(Session session, string? deviceId, string path)
    {
        var token = session.Stop.Token;
        token.ThrowIfCancellationRequested();
        using var enumerator = AudioDevices.CreateEnumerator();
        using var endpoint = AudioDevices.GetEndpoint(enumerator.Value, deviceId);
        if (((IMMEndpoint)endpoint.Value).GetDataFlow() != Capture)
            throw new ArgumentException("所选设备不是录音设备。", nameof(deviceId));

        token.ThrowIfCancellationRequested();
        using var dataReady = new AutoResetEvent(false);
        using var audio = new ComScope<IAudioClient>(
            endpoint.Value.Activate(typeof(IAudioClient).GUID, InProcessServer, 0));
        var client = audio.Value;
        client.Initialize(Shared, EventCallback | AutoConvertPcm | SrcDefaultQuality,
            TimeSpan.TicksPerMillisecond * 100, 0, PcmWaveWriter.Format, 0);
        client.SetEventHandle(dataReady.SafeWaitHandle.DangerousGetHandle());
        using var capture = new ComScope<IAudioCaptureClient>(client.GetService(typeof(IAudioCaptureClient).GUID));
        var samples = new short[client.GetBufferSize()];
        WaitHandle[] events = [token.WaitHandle, dataReady];
        token.ThrowIfCancellationRequested();
        using var writer = new PcmWaveWriter(path);
        token.ThrowIfCancellationRequested();
        client.Start();
        try
        {
            session.Started.SetResult();
            long lastPacket = Stopwatch.GetTimestamp();
            while (WaitHandle.WaitAny(events, 500) != 0)
            {
                // 拔出设备后可能不再触发事件，定期查询可拿到设备失效的 HRESULT。
                if (Drain(capture.Value, writer, samples, token))
                    lastPacket = Stopwatch.GetTimestamp();
                else if (Stopwatch.GetElapsedTime(lastPacket) > TimeSpan.FromSeconds(5))
                    throw new IOException("录音设备已连续 5 秒未返回音频数据。");
            }
        }
        finally
        {
            client.Stop();
        }

        // 停止生产数据后读完队列，尾音等待由主控负责。
        Drain(capture.Value, writer, samples, CancellationToken.None);
        return writer.Duration;
    }

    private bool Drain(IAudioCaptureClient capture, PcmWaveWriter writer, short[] samples, CancellationToken token)
    {
        int total = 0;
        float peak = 0;
        while (!token.IsCancellationRequested && capture.GetNextPacketSize() > 0)
        {
            capture.GetBuffer(out var data, out var frames, out var flags, 0, 0);
            if (frames == 0)
                break;
            try
            {
                if ((flags & Silent) != 0)
                    Array.Clear(samples, 0, (int)frames);
                else
                    Marshal.Copy(data, samples, 0, (int)frames);
            }
            finally
            {
                capture.ReleaseBuffer(frames);
            }

            peak = Math.Max(peak, writer.Append(samples.AsSpan(0, (int)frames)));
            total += (int)frames;
        }
        if (total > 0)
            Level?.Invoke(peak);
        return total > 0;
    }
}
