using System.Diagnostics;
using System.Globalization;
using System.Text.RegularExpressions;

namespace VoiceDrop;

internal sealed record Clip(string Id, string Directory, AudioFormat Format, DateTime CreatedUtc,
    bool Pending = true, long Size = 0, long ModifiedTicks = 0)
{
    public string File => Path.Combine(Directory, $"{Id}.{Format.ToString().ToLowerInvariant()}");
    public string Label => CreatedUtc.ToLocalTime().ToString("MM-dd  HH:mm:ss", CultureInfo.InvariantCulture);
    public bool IsValid => Id != null && Regex.IsMatch(Id, @"^VoiceDrop-\d{8}-\d{6}-[0-9a-f]{10}$")
        && Enum.IsDefined(Format) && !string.IsNullOrEmpty(Directory)
        && Path.IsPathFullyQualified(Directory) && !Directory.StartsWith(@"\\", StringComparison.Ordinal);
}

internal sealed class RecordingLibrary(string root)
{
    private readonly List<Clip> _items = [];
    private string Ledger => Path.Combine(root, "recordings.json");
    private string Staging => Path.Combine(root, "Pending");
    public IReadOnlyList<Clip> Items => _items;
    public string Source(Clip clip) => Path.Combine(Staging, clip.Id + ".wav");
    public string? AvailablePath(Clip clip) => File.Exists(clip.File) ? clip.File :
        File.Exists(Source(clip)) ? Source(clip) : null;

    public void Load()
    {
        Directory.CreateDirectory(Staging);
        var entries = File.Exists(Ledger) ? AppStorage.Load<List<Clip>>(Ledger) : [];
        if (entries.Any(e => e == null || !e.IsValid))
            throw new InvalidDataException("录音列表包含无效条目，已停止自动清理。");
        _items.Clear();
        _items.AddRange(entries.Where(x => AvailablePath(x) != null));
        var ids = new HashSet<string>(_items.Select(x => x.Id));
        // 进程非正常退出时，原始录音可能还没进入待处理列表。
        foreach (string p in Directory.EnumerateFiles(Staging, "VoiceDrop-*.wav"))
        {
            var info = new FileInfo(p);
            string id = Path.GetFileNameWithoutExtension(p);
            if (ids.Contains(id) || info.Length <= 44) continue;
            var entry = new Clip(id, Path.Combine(root, "Recordings"), AudioFormat.Wav, info.CreationTimeUtc);
            if (entry.IsValid) _items.Add(entry);
        }
        _items.Sort((x, y) => y.CreatedUtc.CompareTo(x.CreatedUtc));
    }

    public Clip New(AppSettings settings)
    {
        string id = "VoiceDrop-" + DateTime.Now.ToString("yyyyMMdd-HHmmss-", CultureInfo.InvariantCulture)
            + Guid.NewGuid().ToString("N")[..10];
        return new Clip(id, Path.GetFullPath(settings.Folder), settings.Format, DateTime.UtcNow);
    }

    public void Track(Clip clip)
    {
        if (!clip.IsValid) throw new ArgumentException("无效录音路径。", nameof(clip));
        _items.RemoveAll(x => x.Id == clip.Id);
        _items.Insert(0, clip);
        Save();
    }

    public async Task<Clip> PrepareAsync(Clip clip, CancellationToken token)
    {
        string source = Source(clip);
        if (!File.Exists(clip.File))
        {
            Directory.CreateDirectory(clip.Directory);
            if (string.Equals(source, clip.File, StringComparison.OrdinalIgnoreCase))
                throw new IOException("请选择与临时目录不同的录音文件夹。");
            await AudioEncoder.EncodeAsync(source, clip.File, clip.Format, token);
        }
        var info = new FileInfo(clip.File);
        if (info.Length == 0 || (clip.Size != 0 && (info.Length != clip.Size || info.LastWriteTimeUtc.Ticks != clip.ModifiedTicks)))
            throw new IOException("原文件已变更，请在文件夹中检查。");
        var ready = clip with { Size = info.Length, ModifiedTicks = info.LastWriteTimeUtc.Ticks };
        Track(ready);
        if (!string.Equals(source, clip.File, StringComparison.OrdinalIgnoreCase)) File.Delete(source);
        return ready;
    }

    public void Complete(Clip clip)
    {
        int index = _items.FindIndex(x => x.Id == clip.Id);
        if (index == -1) throw new InvalidOperationException("找不到录音条目。");
        _items[index] = clip with { Pending = false };
        Save();
    }

    public void Cleanup(int keepDays, DateTime now)
    {
        if (keepDays <= 0) return;
        var cutoff = now.AddDays(-keepDays);
        bool changed = false;
        foreach (var clip in _items.ToArray())
        {
            if (clip.Pending || clip.CreatedUtc >= cutoff || clip.Size == 0 || !clip.IsValid) continue;
            try
            {
                var info = new FileInfo(clip.File);
                if (info.Exists)
                {
                    if (info.Attributes.HasFlag(FileAttributes.ReparsePoint) || info.Length != clip.Size
                        || info.LastWriteTimeUtc.Ticks != clip.ModifiedTicks || FileClipboard.Contains(info.FullName)) continue;
                    info.Delete();
                }
                _items.Remove(clip);
                changed = true;
            }
            catch (Exception ex) when (ex is IOException or UnauthorizedAccessException)
            {
                Trace.TraceWarning("暂时无法清理录音：{0}", ex.Message);
            }
        }
        if (changed) Save();
    }

    private void Save() => AppStorage.Save(Ledger, _items);
}
