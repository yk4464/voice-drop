using System.Windows.Input;

namespace VoiceDrop.Input;

[Flags]
public enum Modifiers
{
    None = 0,
    Alt = 1,
    Control = 2,
    Shift = 4,
    Win = 8
}

public sealed record Shortcut(int Key, Modifiers Modifiers)
{
    private const Modifiers All = Modifiers.Control | Modifiers.Alt | Modifiers.Shift | Modifiers.Win;

    internal bool IsMouse => Key is 5 or 6;

    // 包括 Shift 输入的大写字母、数字行符号、标点以及单独占用修饰键的情况。
    public bool AffectsTyping =>
        (Modifiers & (Modifiers.Control | Modifiers.Alt | Modifiers.Win)) == 0
        && (KeyTransition.ModifierOf(Key) != Modifiers.None
            || Key is 0x08 or 0x09 or 0x0D or 0x14 or >= 0x20 and <= 0x28
                or 0x2D or 0x2E or >= 0x30 and <= 0x5A or >= 0x60 and <= 0x6F
                or >= 0xBA and <= 0xC0 or >= 0xDB and <= 0xDF or 0xE2);

    public string DisplayName
    {
        get
        {
            var parts = new List<string>(5);
            if (Modifiers.HasFlag(Modifiers.Control)) parts.Add("Ctrl");
            if (Modifiers.HasFlag(Modifiers.Alt)) parts.Add("Alt");
            if (Modifiers.HasFlag(Modifiers.Shift)) parts.Add("Shift");
            if (Modifiers.HasFlag(Modifiers.Win)) parts.Add("Win");
            parts.Add(KeyName(Key));
            return string.Join(" + ", parts);
        }
    }

    public string? Validate()
    {
        if ((Modifiers & ~All) != 0)
            return "快捷键包含未知的修饰键。";
        if (Key == 0x1B)
            return "Esc 用于取消录音，请选择其他键。";
        if (Key is 0x10 or 0x11 or 0x12)
            return "请明确选择左侧或右侧的修饰键。";
        if (!IsMouse && (Key is < 0x08 or > 0xFE or 0xE5 or 0xE7
            || KeyInterop.KeyFromVirtualKey(Key) == System.Windows.Input.Key.None))
            return "请选择 Windows 能识别的按键或鼠标侧键。";
        if ((KeyTransition.ModifierOf(Key) & Modifiers) != 0)
            return "主键不能同时作为同一种修饰键。";

        if (Key == 0x56 && Modifiers == Modifiers.Control)
            return "Ctrl + V 用于粘贴，请选择其他快捷键。";
        if ((Key, Modifiers) is (0x09, Modifiers.Alt or (Modifiers.Alt | Modifiers.Shift) or Modifiers.Win)
            or (0x73, Modifiers.Alt) or (0x4C, Modifiers.Win)
            or (0x2E, Modifiers.Control | Modifiers.Alt))
            return "这个组合用于系统操作，请选择其他快捷键。";
        return null;
    }

    public bool IsRegisteredElsewhere() =>
        !IsMouse && Validate() is null && NativeMethods.HasHotkeyConflict(Key, Modifiers);

    private static string KeyName(int key) => key switch
    {
        5 => "鼠标侧键 1",
        6 => "鼠标侧键 2",
        0x08 => "Backspace",
        0x0D => "Enter",
        0x14 => "Caps Lock",
        0x1B => "Esc",
        0x20 => "空格",
        0x21 => "Page Up",
        0x22 => "Page Down",
        0x2C => "Print Screen",
        >= 0x30 and <= 0x39 or >= 0x41 and <= 0x5A => ((char)key).ToString(),
        0x5B => "左 Win",
        0x5C => "右 Win",
        0x5D => "菜单键",
        >= 0x60 and <= 0x69 => $"小键盘 {key - 0x60}",
        0x90 => "Num Lock",
        0x91 => "Scroll Lock",
        0xA0 => "左 Shift",
        0xA1 => "右 Shift",
        0xA2 => "左 Ctrl",
        0xA3 => "右 Ctrl",
        0xA4 => "左 Alt",
        0xA5 => "右 Alt",
        _ => KeyInterop.KeyFromVirtualKey(key) is { } name && name != System.Windows.Input.Key.None
            ? name.ToString() : $"VK 0x{key:X2}"
    };
}
