using System.Runtime.InteropServices;

namespace VoiceDrop;

/// <summary>只在可能投递给 Codex 的期间订阅前台变化，离开后即使切回来也不继续粘贴。</summary>
internal sealed class FocusGuard : IDisposable
{
    private readonly WindowTarget _target;
    private readonly WinEvent _changed;
    private nint _foreground, _focus;
    private int _lost;
    private bool _capturing, _recheck;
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

    public async Task<ComposerFocus?> CaptureAsync()
    {
        if (!Current) return null;
        _capturing = true;
        ComposerFocus? first;
        try { first = await AttachmentDelivery.CaptureAsync(_target); }
        finally { _capturing = false; }
        if (!Current) return null;
        if (!_recheck) return first;

        // 刚点入编辑框时，焦点通知可能晚于热键到达。只接受两次均确认的同一编辑框。
        if (first == null || first.Recovered) return null;
        var check = await AttachmentDelivery.CaptureAsync(_target);
        return Current && first.Matches(check) ? first with { Recovered = true } : null;
    }

    private void Changed(nint hook, uint evt, nint hwnd, int obj, int child, uint thread, uint timestamp)
    {
        if (evt == 0x8005 && _target.IsCurrent)
        {
            // Codex 主窗口和快捷对话共用进程，后台窗口的控件事件不代表当前窗口失焦。
            nint root = GetAncestor(hwnd, 2);
            if (root != 0 && root != _target.Handle) return;
            if (root == _target.Handle && _capturing && !_recheck)
            {
                _recheck = true;
                return;
            }
        }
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
    [DllImport("user32.dll")] private static extern nint GetAncestor(nint hwnd, uint flags);
    [DllImport("user32.dll")] private static extern nint SetWinEventHook(uint min, uint max, nint module, WinEvent fn, uint process, uint thread, uint flags);
    [DllImport("user32.dll")] private static extern bool UnhookWinEvent(nint hook);
}
