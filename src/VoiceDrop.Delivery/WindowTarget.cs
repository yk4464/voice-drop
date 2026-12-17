using System.Runtime.InteropServices;
using System.Text;
using Microsoft.Win32.SafeHandles;

namespace VoiceDrop.Delivery;

public readonly record struct WindowTarget(nint Handle, uint ProcessId, string Executable, string Family)
{
    public static nint Foreground => GetForegroundWindow();
    public bool IsCurrent => Handle != 0 && Handle == Foreground && ProcessId == IdOf(Handle);
    public bool IsCodex =>
        Family.Equals("OpenAI.Codex_2p2nqsd0c76g0", StringComparison.OrdinalIgnoreCase)
        && (Executable.Equals("ChatGPT.exe", StringComparison.OrdinalIgnoreCase)
            || Executable.Equals("Codex.exe", StringComparison.OrdinalIgnoreCase));

    public static WindowTarget Read(nint window)
    {
        uint pid = IdOf(window);
        if (pid == 0) return new(window, 0, "", "");
        using var handle = OpenProcess(0x1000, false, pid);
        if (handle.IsInvalid) return new(window, pid, "", "");
        var path = new StringBuilder(1024);
        int size = path.Capacity;
        string exe = QueryFullProcessImageName(handle, 0, path, ref size) ? Path.GetFileName(path.ToString()) : "";
        var package = new StringBuilder(256);
        size = package.Capacity;
        string family = GetPackageFamilyName(handle, ref size, package) == 0 ? package.ToString() : "";
        return new(window, pid, exe, family);
    }

    private static uint IdOf(nint hwnd)
    {
        GetWindowThreadProcessId(hwnd, out var id);
        return id;
    }

    [DllImport("user32.dll")] private static extern nint GetForegroundWindow();
    [DllImport("user32.dll")] private static extern uint GetWindowThreadProcessId(nint hwnd, out uint pid);
    [DllImport("kernel32.dll")] private static extern SafeProcessHandle OpenProcess(uint access, bool inherit, uint pid);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode)]
    private static extern bool QueryFullProcessImageName(SafeProcessHandle process, uint flags, StringBuilder fileName, ref int size);
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
    private static extern int GetPackageFamilyName(SafeProcessHandle process, ref int length, StringBuilder name);
}
