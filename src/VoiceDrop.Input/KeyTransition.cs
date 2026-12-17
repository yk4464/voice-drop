namespace VoiceDrop.Input;

internal readonly record struct KeyTransition(int Key, bool Down)
{
    internal static KeyTransition? Keyboard(int message, int key, int scanCode, int flags)
    {
        // 排除 LLKHF_INJECTED 和 LLKHF_LOWER_IL_INJECTED。
        if ((flags & 0x12) != 0 || key is < 8 or > 254
            || message is not (0x100 or 0x101 or 0x104 or 0x105))
            return null;

        bool extended = (flags & 1) != 0;
        key = key switch
        {
            0x10 => (scanCode & 0xFF) == 0x36 ? 0xA1 : 0xA0,
            0x11 => extended ? 0xA3 : 0xA2,
            0x12 => extended ? 0xA5 : 0xA4,
            _ => key
        };
        return new(key, message is 0x100 or 0x104);
    }

    internal static KeyTransition? Mouse(int message, int mouseData, int flags)
    {
        // 只接受物理侧键的 WM_XBUTTONDOWN 和 WM_XBUTTONUP。
        if ((flags & 3) != 0 || message is not (0x20B or 0x20C))
            return null;
        return (mouseData >>> 16) switch
        {
            1 => new(5, message == 0x20B),
            2 => new(6, message == 0x20B),
            _ => null
        };
    }

    internal static Modifiers ModifierOf(int key) => key switch
    {
        0xA0 or 0xA1 => Modifiers.Shift,
        0xA2 or 0xA3 => Modifiers.Control,
        0xA4 or 0xA5 => Modifiers.Alt,
        0x5B or 0x5C => Modifiers.Win,
        _ => Modifiers.None
    };

    // 左右各用四位，组合匹配时合并，松开时仍能识别最初按下的一侧。
    internal static int SideOf(int key) =>
        (int)ModifierOf(key) << (key is 0xA1 or 0xA3 or 0xA5 or 0x5C ? 4 : 0);
}
