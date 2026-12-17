using System.Runtime.InteropServices;

namespace VoiceDrop.Delivery;

internal static class PasteKeys
{
    private const ushort Ctrl = 0x11, V = 0x56;

    [StructLayout(LayoutKind.Explicit, Size = 40)]
    private struct Input
    {
        [FieldOffset(0)] public uint Type;
        [FieldOffset(8)] public ushort Key;
        [FieldOffset(12)] public uint Flags;
    }

    private static Input Key(ushort code, bool up = false) => new() { Type = 1, Key = code, Flags = up ? 2u : 0u };

    internal static bool Ready => !Down(Ctrl) && !Down(0x10) && !Down(0x12)
        && !Down(0x5B) && !Down(0x5C) && !Down(V) && !Down(1) && !Down(2);
    private static bool Down(int vk) => (GetAsyncKeyState(vk) & 0x8000) != 0;

    internal static bool TryPaste(WindowTarget window, FileClipboard clipboard)
    {
        if (!Environment.Is64BitProcess || !Ready || !clipboard.IsCurrent || !window.IsCurrent) return false;
        Input[] inputs = [Key(Ctrl), Key(V), Key(V, true), Key(Ctrl, true)];
        uint count = SendInput((uint)inputs.Length, inputs, Marshal.SizeOf<Input>());
        if (count is > 0 and < 4)
        {
            Input[] release = count == 2 ? [Key(V, true), Key(Ctrl, true)] : [Key(Ctrl, true)];
            SendInput((uint)release.Length, release, Marshal.SizeOf<Input>());
        }
        return count == 4;
    }

    [DllImport("user32.dll")] private static extern short GetAsyncKeyState(int key);
    [DllImport("user32.dll")] private static extern uint SendInput(uint count, Input[] inputs, int size);
}
