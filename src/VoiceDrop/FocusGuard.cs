using System.Runtime.InteropServices;

namespace VoiceDrop;

/// <summary>只在可能投递给 Codex 的期间订阅前台变化，离开后即使切回来也不继续粘贴。</summary>
internal sealed class FocusGuard : IDisposable
{
    private readonly WindowTarget _target;
    private readonly WinEvent _changed;
    private nint _foreground, _focus;
    private int _lost;
    public bool Current => Volatile.Read(ref _lost) == 0 && _target.IsCurrent;

    public FocusGuard(WindowTarget window)
    {
        _target = window;
        _changed = Changed;
        if (!window.IsCodex || !window.IsCurrent)
        {
            _lost = 1;
            return;
        }
        _foreground = SetWinEventHook(3, 3, 0, _changed, 0, 0, 0);
        _focus = SetWinEventHook(0x8005, 0x8005, 0, _changed, window.ProcessId, 0, 0);
        if (_foreground == 0 || _focus == 0) _lost = 1;
    }

    private void Changed(nint hook, uint evt, nint hwnd, int obj, int child, uint thread, uint timestamp)
    {
        if (evt == 0x8005 || hwnd != _target.Handle) Interlocked.Exchange(ref _lost, 1);
    }

    public void Dispose()
    {
        Interlocked.Exchange(ref _lost, 1);
        if (_foreground != 0) UnhookWinEvent(_foreground);
        if (_focus != 0) UnhookWinEvent(_focus);
        _foreground = _focus = 0;
        GC.KeepAlive(_changed);
    }

    private delegate void WinEvent(nint hook, uint evt, nint hwnd, int obj, int child, uint thread, uint timestamp);
    [DllImport("user32.dll")] private static extern nint SetWinEventHook(uint min, uint max, nint module, WinEvent fn, uint process, uint thread, uint flags);
    [DllImport("user32.dll")] private static extern bool UnhookWinEvent(nint hook);
}
