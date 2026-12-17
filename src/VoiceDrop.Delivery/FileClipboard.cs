using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Text;

namespace VoiceDrop.Delivery;

/// <summary>一次投递持有的文件剪贴板。只有内容仍属于本次操作时才允许回滚。</summary>
public sealed class FileClipboard : IDisposable
{
    private const uint Drop = 15, Bitmap = 2, MetafilePicture = 3, Palette = 9, EnhancedMetafile = 14;
    private const uint Moveable = 2;
    private const int MaxBackup = 64 * 1024 * 1024;
    private readonly List<Block> _saved = new();
    private uint _sequence;
    private readonly string _file;
    public bool CanRestore { get; private set; }
    public bool IsCurrent => _sequence != 0 && _sequence == GetClipboardSequenceNumber();

    public static uint Sequence => GetClipboardSequenceNumber();

    private FileClipboard(string file) => _file = file;

    public static FileClipboard Copy(string path, bool preservePrevious, uint? expectedSequence = null, bool requireBackup = false)
    {
        string file = Path.GetFullPath(path);
        if (!File.Exists(file)) throw new FileNotFoundException("录音文件不存在。", file);

        var lease = new FileClipboard(file);
        try
        {
            using var block = MakeFileList(file);
            using var access = new Access(true);
            if (expectedSequence is { } expected && expected != Sequence)
                throw new InvalidOperationException("剪贴板已有新内容，录音已保留。");
            if (preservePrevious) lease.CanRestore = lease.Snapshot();
            if (requireBackup && !lease.CanRestore)
                throw new InvalidOperationException("无法完整备份当前剪贴板，测试已停止。");
            if (!EmptyClipboard()) throw new Win32Exception(Marshal.GetLastWin32Error());
            try
            {
                block.Transfer();
                if (!ContainsOpen(file)) throw new IOException("未能从剪贴板读回录音文件。");
            }
            catch
            {
                if (lease.CanRestore) lease.ReplaceWithSnapshot();
                throw;
            }
            lease._sequence = Sequence;
            return lease;
        }
        catch
        {
            lease.Dispose();
            throw;
        }
    }

    public static bool Contains(string path)
    {
        using var access = new Access(false);
        return ContainsOpen(Path.GetFullPath(path));
    }

    private static bool ContainsOpen(string path)
    {
        nint handle = GetClipboardData(Drop);
        if (handle == 0) return false;
        uint count = DragQueryFileW(handle, uint.MaxValue, null, 0);
        var name = new StringBuilder(32768);
        for (uint i = 0; i < count; i++)
        {
            name.Clear();
            if (DragQueryFileW(handle, i, name, (uint)name.Capacity) != 0
                && path.Equals(name.ToString(), StringComparison.OrdinalIgnoreCase)) return true;
        }
        return false;
    }

    public bool Restore()
    {
        if (!CanRestore || !IsCurrent) return false;
        using var access = new Access(true);
        if (!IsCurrent || !ContainsOpen(_file)) return false;
        ReplaceWithSnapshot();
        _sequence = 0;
        CanRestore = false;
        return true;
    }

    private void ReplaceWithSnapshot()
    {
        if (!EmptyClipboard()) throw new Win32Exception(Marshal.GetLastWin32Error());
        foreach (var item in _saved) item.Transfer();
    }

    private bool Snapshot()
    {
        // 按原顺序保留富文本、图片和文件列表。私有句柄和延迟渲染失败时不做残缺还原。
        ulong total = 0;
        uint format = 0;
        while (true)
        {
            format = EnumClipboardFormats(format);
            if (format == 0) return Marshal.GetLastWin32Error() == 0;
            if (format is >= 0x80 and <= 0x8E or >= 0x0200 and <= 0x03FF || _saved.Count >= 128) return false;
            nint value = GetClipboardData(format);
            if (value == 0) return false;
            if (format is not (Bitmap or MetafilePicture or Palette or EnhancedMetafile))
            {
                ulong size = GlobalSize(value);
                if (size == 0 || size > MaxBackup || (total += size) > MaxBackup) return false;
            }

            nint copy = OleDuplicateData(value, (ushort)format, Moveable);
            if (copy == 0) return false;
            _saved.Add(new Block(format, copy));
        }
    }

    // DROPFILES 固定为 20 字节，紧随 UTF-16 路径列表和双空字符结束符。
    private static Block MakeFileList(string file)
    {
        byte[] names = Encoding.Unicode.GetBytes(file + "\0\0");
        nint handle = GlobalAlloc(Moveable | 0x40, (nuint)(20 + names.Length));
        if (handle == 0) throw new OutOfMemoryException();
        var block = new Block(Drop, handle);
        nint ptr = GlobalLock(handle);
        if (ptr == 0)
        {
            block.Dispose();
            throw new Win32Exception(Marshal.GetLastWin32Error());
        }
        try
        {
            Marshal.WriteInt32(ptr, 0, 20);
            Marshal.WriteInt32(ptr, 16, 1);
            Marshal.Copy(names, 0, ptr + 20, names.Length);
        }
        finally { GlobalUnlock(handle); }
        return block;
    }

    public void Dispose()
    {
        foreach (var item in _saved) item.Dispose();
        _saved.Clear();
        CanRestore = false;
    }

    private sealed class Block(uint format, nint handle) : IDisposable
    {
        private nint _handle = handle;

        public void Transfer()
        {
            if (SetClipboardData(format, _handle) == 0)
                throw new Win32Exception(Marshal.GetLastWin32Error(), "写入剪贴板失败。");
            _handle = 0;
        }

        public void Dispose()
        {
            nint h = Interlocked.Exchange(ref _handle, 0);
            if (h == 0) return;
            if (format is Bitmap or Palette) DeleteObject(h);
            else if (format == EnhancedMetafile) DeleteEnhMetaFile(h);
            else
            {
                if (format == MetafilePicture)
                {
                    nint p = GlobalLock(h);
                    if (p != 0)
                    {
                        DeleteMetaFile(Marshal.ReadIntPtr(p, IntPtr.Size == 8 ? 16 : 12));
                        GlobalUnlock(h);
                    }
                }
                GlobalFree(h);
            }
        }
    }

    private sealed class Access : IDisposable
    {
        private readonly nint _owner;
        public Access(bool write)
        {
            if (write)
            {
                _owner = CreateWindowExW(0, "STATIC", "", 0, 0, 0, 0, 0, -3, 0, 0, 0);
                if (_owner == 0) throw new Win32Exception(Marshal.GetLastWin32Error());
            }
            for (int i = 0; i < 7; i++)
            {
                if (OpenClipboard(_owner)) return;
                Thread.Sleep(12 + i * 8);
            }
            if (_owner != 0) DestroyWindow(_owner);
            throw new IOException("剪贴板正被占用，请稍后重试。");
        }

        public void Dispose()
        {
            CloseClipboard();
            if (_owner != 0) DestroyWindow(_owner);
        }
    }

    [DllImport("user32.dll", SetLastError = true, CharSet = CharSet.Unicode)]
    private static extern nint CreateWindowExW(uint ex, string cls, string title, uint style, int x, int y, int w, int h, nint parent, nint menu, nint instance, nint param);
    [DllImport("user32.dll")] private static extern bool DestroyWindow(nint hwnd);
    [DllImport("user32.dll")] private static extern bool OpenClipboard(nint hwnd);
    [DllImport("user32.dll")] private static extern bool CloseClipboard();
    [DllImport("user32.dll", SetLastError = true)] private static extern bool EmptyClipboard();
    [DllImport("user32.dll", SetLastError = true)] private static extern uint EnumClipboardFormats(uint format);
    [DllImport("user32.dll")] private static extern nint GetClipboardData(uint format);
    [DllImport("user32.dll", SetLastError = true)] private static extern nint SetClipboardData(uint format, nint data);
    [DllImport("user32.dll")] private static extern uint GetClipboardSequenceNumber();
    [DllImport("kernel32.dll")] private static extern nint GlobalAlloc(uint flags, nuint bytes);
    [DllImport("kernel32.dll")] private static extern nuint GlobalSize(nint handle);
    [DllImport("kernel32.dll", SetLastError = true)] private static extern nint GlobalLock(nint handle);
    [DllImport("kernel32.dll")] private static extern bool GlobalUnlock(nint handle);
    [DllImport("kernel32.dll")] private static extern nint GlobalFree(nint handle);
    [DllImport("gdi32.dll")] private static extern bool DeleteObject(nint handle);
    [DllImport("gdi32.dll")] private static extern bool DeleteEnhMetaFile(nint handle);
    [DllImport("gdi32.dll")] private static extern bool DeleteMetaFile(nint handle);
    [DllImport("ole32.dll")] private static extern nint OleDuplicateData(nint data, ushort format, uint flags);
    [DllImport("shell32.dll", CharSet = CharSet.Unicode)] private static extern uint DragQueryFileW(nint drop, uint index, StringBuilder? name, uint capacity);
}
