using System.ComponentModel;
using System.Runtime.InteropServices;

namespace VoiceDrop.Input;

internal static class NativeMethods
{
    internal delegate nint HookProc(int code, nuint message, nint data);

    internal static nint Install(int kind, HookProc callback)
    {
        nint module = GetModuleHandleW(null);
        if (module == 0) throw new Win32Exception();
        nint hook = SetWindowsHookExW(kind, callback, module, 0);
        return hook != 0 ? hook : throw new Win32Exception();
    }

    internal static void Remove(ref nint hook)
    {
        // 系统也可能因回调超时预先移除钩子。
        const int InvalidHookHandle = 1404;
        if (hook != 0 && !UnhookWindowsHookEx(hook) && Marshal.GetLastPInvokeError() != InvalidHookHandle)
            throw new Win32Exception();
        hook = 0;
    }

    internal static bool IsDown(int key) => GetAsyncKeyState(key) < 0;

    internal static bool HasHotkeyConflict(int key, Modifiers modifiers)
    {
        const int AlreadyRegistered = 1409;
        // 独立标识避免注销同一线程中其他组件注册的快捷键。
        ushort id = GlobalAddAtomW($"VoiceDrop.{Guid.NewGuid():N}");
        if (id == 0) throw new Win32Exception();
        try
        {
            if (!RegisterHotKey(0, id, (uint)modifiers, (uint)key))
                return Marshal.GetLastPInvokeError() == AlreadyRegistered;
            if (!UnregisterHotKey(0, id)) throw new Win32Exception();
            return false;
        }
        finally
        {
            GlobalDeleteAtom(id);
        }
    }

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, ExactSpelling = true, SetLastError = true)]
    private static extern nint GetModuleHandleW(string? moduleName);

    [DllImport("user32.dll", ExactSpelling = true, SetLastError = true)]
    private static extern nint SetWindowsHookExW(int kind, HookProc callback, nint module, uint threadId);

    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool UnhookWindowsHookEx(nint hook);

    [DllImport("user32.dll")]
    internal static extern nint CallNextHookEx(nint hook, int code, nuint message, nint data);

    [DllImport("user32.dll")]
    internal static extern nint GetForegroundWindow();

    [DllImport("user32.dll")]
    private static extern short GetAsyncKeyState(int key);

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, ExactSpelling = true, SetLastError = true)]
    private static extern ushort GlobalAddAtomW(string name);

    [DllImport("kernel32.dll")]
    private static extern ushort GlobalDeleteAtom(ushort atom);

    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool RegisterHotKey(nint window, int id, uint modifiers, uint key);

    [DllImport("user32.dll", SetLastError = true)]
    private static extern bool UnregisterHotKey(nint window, int id);
}
