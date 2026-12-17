namespace VoiceDrop.Input;

internal enum Signal { None, Pressed, Released, Cancelled }

internal readonly record struct Decision(bool Suppress, Signal Signal = Signal.None, nint Window = 0);

internal sealed class HotkeyState(Func<nint> foreground)
{
    private Shortcut? _shortcut;
    private Func<nint, bool>? _appliesTo;
    private int _heldSides;
    private int _requiredSides;
    private int _suppressedKey;
    private bool _mainDown;
    private bool _active;
    private bool _waitingForRelease;
    private bool _escapeDown;
    private bool _escapeSuppressed;

    internal bool Enabled { get; set; } = true;
    internal bool ListenForEscape { get; set; }
    internal bool NeedsRecovery => _heldSides != 0 || _mainDown || _escapeDown
        || _waitingForRelease || _suppressedKey != 0;
    internal bool NeedsMouse => _shortcut?.IsMouse == true || _suppressedKey is 5 or 6;

    private Modifiers Held => (Modifiers)((_heldSides | (_heldSides >> 4)) & 15);

    internal Decision Configure(Shortcut shortcut, Func<nint, bool> appliesTo, Func<int, bool> isDown)
    {
        _appliesTo = appliesTo;
        if (_shortcut == shortcut) return default;

        bool cancel = _active;
        _shortcut = shortcut;
        _active = _waitingForRelease = false;
        // 配置可能发生在录入控件的按下事件内，先等已按下的主键抬起。
        _heldSides = 0;
        foreach (int key in (ReadOnlySpan<int>)[0xA0, 0xA1, 0xA2, 0xA3, 0xA4, 0xA5, 0x5B, 0x5C])
            if (isDown(key) || _suppressedKey == key) _heldSides |= KeyTransition.SideOf(key);
        _mainDown = isDown(shortcut.Key) || _suppressedKey == shortcut.Key;
        _escapeDown = _escapeSuppressed || isDown(0x1B);
        return new(false, cancel ? Signal.Cancelled : Signal.None);
    }

    internal Decision Handle(KeyTransition input)
    {
        if (_shortcut is null) return default;
        var (key, down) = input;
        if (key == 0x1B) return Escape(down);
        bool main = key == _shortcut.Key;
        bool suppressed = _suppressedKey == key;
        int side = KeyTransition.SideOf(key);
        if (!main && !suppressed && side == 0) return default;

        int before = _heldSides;
        Modifiers modifiers = Held;
        _heldSides = down ? before | side : before & ~side;
        bool repeat = main && _mainDown;
        if (main) _mainDown = down;

        if (!down)
        {
            if (suppressed) _suppressedKey = 0;
            if (!_mainDown && (Held & _shortcut.Modifiers) == 0)
                _waitingForRelease = false;

            // 任一原始必需键抬起即结束，重新触发则要等所有必需键同时松开。
            if (_active && (main || (_requiredSides & side) != 0))
            {
                _active = false;
                return new(suppressed, Signal.Released);
            }
            return new(suppressed);
        }

        // 一次物理按下只做一次范围判断，切窗或禁用都不改变这次抬起的归属。
        if (suppressed) return new(true);
        if (!main || repeat || !Enabled || _waitingForRelease || _suppressedKey != 0
            || modifiers != _shortcut.Modifiers)
            return default;
        nint window = foreground();
        if (window == 0 || !_appliesTo!(window)) return default;

        _requiredSides = before;
        _suppressedKey = key;
        _active = _waitingForRelease = true;
        return new(true, Signal.Pressed, window);
    }

    private Decision Escape(bool down)
    {
        if (_escapeDown == down) return new(_escapeSuppressed);
        _escapeDown = down;
        if (!down)
        {
            bool suppressed = _escapeSuppressed;
            _escapeSuppressed = false;
            return new(suppressed);
        }
        if (!Enabled || !ListenForEscape) return default;
        _escapeSuppressed = true;
        _active = false;
        return new(true, Signal.Cancelled);
    }

    internal Decision Reset()
    {
        bool cancel = _active;
        _heldSides = _requiredSides = _suppressedKey = 0;
        _active = _waitingForRelease = _mainDown = false;
        _escapeDown = _escapeSuppressed = false;
        return new(false, cancel ? Signal.Cancelled : Signal.None);
    }
}
