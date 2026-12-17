using System.Runtime.ExceptionServices;
using System.Runtime.InteropServices;
using System.Windows.Threading;
using Microsoft.Win32;

namespace VoiceDrop.Input;

public sealed class HotkeyListener : IDisposable
{
    private readonly Dispatcher _dispatcher = Dispatcher.CurrentDispatcher;
    private readonly HotkeyState _state = new(NativeMethods.GetForegroundWindow);
    private readonly NativeMethods.HookProc _keyboardProc;
    private readonly NativeMethods.HookProc _mouseProc;
    private readonly DispatcherTimer _recovery;
    private nint _keyboardHook;
    private nint _mouseHook;
    private bool _disposed;

    public HotkeyListener()
    {
        _keyboardProc = KeyboardCallback;
        _mouseProc = MouseCallback;
        // 被拦截的主键不一定反映在异步键态中，不能据此推断已松开。
        _recovery = new DispatcherTimer(DispatcherPriority.Background, _dispatcher)
        {
            Interval = TimeSpan.FromMinutes(5)
        };
        _recovery.Tick += Recover;
        SystemEvents.PowerModeChanged += PowerChanged;
        SystemEvents.SessionSwitch += SessionChanged;
    }

    public event Action<nint>? Pressed;
    public event Action? Released;
    public event Action? Cancelled;
    public event Action? Interrupted;

    public bool Enabled
    {
        get => _state.Enabled;
        set { VerifyAccess(); _state.Enabled = value; }
    }

    public bool ListenForEscape
    {
        get => _state.ListenForEscape;
        set { VerifyAccess(); _state.ListenForEscape = value; }
    }

    public void Configure(Shortcut shortcut, Func<nint, bool> appliesTo)
    {
        VerifyAccess();
        ArgumentNullException.ThrowIfNull(shortcut);
        ArgumentNullException.ThrowIfNull(appliesTo);
        if (shortcut.Validate() is { } error)
            throw new ArgumentException(error, nameof(shortcut));

        const int KeyboardLowLevel = 13, MouseLowLevel = 14;
        if (_keyboardHook == 0)
            _keyboardHook = NativeMethods.Install(KeyboardLowLevel, _keyboardProc);
        if (shortcut.IsMouse && _mouseHook == 0)
            _mouseHook = NativeMethods.Install(MouseLowLevel, _mouseProc);

        Publish(_state.Configure(shortcut, appliesTo, NativeMethods.IsDown));
        RemoveUnusedMouseHook();
    }

    private nint KeyboardCallback(int code, nuint message, nint data)
    {
        if (code == 0 && !_disposed)
        {
            // KBDLLHOOKSTRUCT 的前三项分别是虚拟键、扫描码和标志。
            var input = KeyTransition.Keyboard((int)message, Marshal.ReadInt32(data),
                Marshal.ReadInt32(data, 4), Marshal.ReadInt32(data, 8));
            if (input is { } key && Process(key)) return 1;
        }
        return NativeMethods.CallNextHookEx(0, code, message, data);
    }

    private nint MouseCallback(int code, nuint message, nint data)
    {
        if (code == 0 && !_disposed && message is 0x20B or 0x20C)
        {
            // MSLLHOOKSTRUCT 的坐标之后是侧键数据和标志，忽略指针位置。
            var input = KeyTransition.Mouse((int)message, Marshal.ReadInt32(data, 8), Marshal.ReadInt32(data, 12));
            if (input is { } key && Process(key)) return 1;
        }
        return NativeMethods.CallNextHookEx(0, code, message, data);
    }

    private bool Process(KeyTransition input)
    {
        try
        {
            bool recovering = _state.NeedsRecovery;
            Decision decision = _state.Handle(input);
            if (decision.Signal != Signal.None || recovering != _state.NeedsRecovery)
                Publish(decision);
            if (_mouseHook != 0 && input.Key is 5 or 6 && !_state.NeedsMouse)
                _dispatcher.BeginInvoke(RemoveUnusedMouseHook);
            return decision.Suppress;
        }
        catch (Exception error)
        {
            // 范围判定失败时放行，异常交回应用线程，不跨越非托管回调边界。
            _dispatcher.BeginInvoke((Action)ExceptionDispatchInfo.Capture(error).Throw);
            return false;
        }
    }

    private void Publish(Decision decision)
    {
        if (!_state.NeedsRecovery || decision.Signal == Signal.Pressed)
            _recovery.Stop();
        if (_state.NeedsRecovery && !_recovery.IsEnabled)
            _recovery.Start();
        if (decision.Signal != Signal.None) Enqueue(decision);
    }

    private void Enqueue(Decision decision)
    {
        // 钩子内只做匹配和范围判断，应用事件按原顺序在消息循环中交付。
        _dispatcher.BeginInvoke(DispatcherPriority.Input, () =>
        {
            if (_disposed) return;
            switch (decision.Signal)
            {
                case Signal.Pressed: Pressed?.Invoke(decision.Window); break;
                case Signal.Released: Released?.Invoke(); break;
                case Signal.Cancelled: Cancelled?.Invoke(); break;
            }
        });
    }

    private void RemoveUnusedMouseHook()
    {
        if (!_state.NeedsMouse) NativeMethods.Remove(ref _mouseHook);
    }

    private void PowerChanged(object sender, PowerModeChangedEventArgs e)
    {
        if (e.Mode is PowerModes.Suspend or PowerModes.Resume)
            _dispatcher.BeginInvoke(Reset);
    }

    private void SessionChanged(object sender, SessionSwitchEventArgs e)
    {
        if (e.Reason is SessionSwitchReason.SessionLock or SessionSwitchReason.SessionUnlock
            or SessionSwitchReason.ConsoleDisconnect or SessionSwitchReason.RemoteDisconnect)
            _dispatcher.BeginInvoke(Reset);
    }

    private void Recover(object? sender, EventArgs e) => Reset();

    private void Reset()
    {
        if (_disposed) return;
        bool wasRecording = ListenForEscape;
        _state.Reset();
        _recovery.Stop();
        RemoveUnusedMouseHook();
        if (wasRecording) Interrupted?.Invoke();
    }

    private void VerifyAccess()
    {
        _dispatcher.VerifyAccess();
        ObjectDisposedException.ThrowIf(_disposed, this);
    }

    public void Dispose()
    {
        _dispatcher.VerifyAccess();
        if (_disposed) return;
        _disposed = true;
        _recovery.Stop();
        SystemEvents.PowerModeChanged -= PowerChanged;
        SystemEvents.SessionSwitch -= SessionChanged;
        try
        {
            NativeMethods.Remove(ref _mouseHook);
        }
        finally
        {
            NativeMethods.Remove(ref _keyboardHook);
        }
        GC.KeepAlive(this);
    }
}
