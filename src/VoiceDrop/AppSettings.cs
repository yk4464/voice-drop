using Microsoft.Win32;
using System.Text.Json;
using System.Text.Json.Serialization;

namespace VoiceDrop;

internal enum TalkMode { Hold, Toggle }

internal sealed record AppSettings
{
    public Shortcut Hotkey { get; init; } = new(0x5D, Modifiers.None);
    public TalkMode Mode { get; init; }
    public string? DeviceId { get; init; }
    public AudioFormat Format { get; init; } = AudioFormat.M4a;
    public bool AutoSend { get; init; }
    public bool Restricted { get; init; }
    public string[] AllowedApps { get; init; } = ["Codex"];
    public string Folder { get; init; } = Path.Combine(AppStorage.Root, "Recordings");
    public int KeepDays { get; init; } = 7;

    public bool Allows(nint hwnd)
    {
        if (!Restricted) return true;
        var target = WindowTarget.Read(hwnd);
        return AllowedApps.Any(a => a.Equals("Codex", StringComparison.OrdinalIgnoreCase)
            ? target.IsCodex : a.Equals(target.Executable, StringComparison.OrdinalIgnoreCase));
    }

    public string? Validate()
    {
        if (Hotkey == null) return "请先设置快捷键。";
        if (Hotkey.Validate() is { } error) return error;
        if (!Enum.IsDefined(Mode) || !Enum.IsDefined(Format)) return "录音模式或音频格式无效。";
        if (KeepDays is not (0 or 1 or 3 or 7 or 14 or 30 or 90)) return "请选择保留时间。";
        if (string.IsNullOrWhiteSpace(Folder) || !Path.IsPathFullyQualified(Folder)
            || Folder.StartsWith(@"\\", StringComparison.Ordinal) || Folder.IndexOfAny(Path.GetInvalidPathChars()) >= 0)
            return "请选择本机的录音文件夹。";
        if (AllowedApps == null || (Restricted && AllowedApps.Length == 0)) return "请至少填写一个应用。";
        if (AllowedApps.Any(x => string.IsNullOrWhiteSpace(x) || (x != "Codex" &&
                (x.Length <= 4 || !x.EndsWith(".exe", StringComparison.OrdinalIgnoreCase)
                || x.IndexOfAny(Path.GetInvalidFileNameChars()) >= 0))))
            return "请用应用程序名，例如 Codex、notepad.exe。";
        return null;
    }

    public static string[] ParseApps(string apps) =>
        apps.Split([',', '，', '、', ';', '；', '\n'], StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries)
        .Select(s => s.Equals("Codex", StringComparison.OrdinalIgnoreCase) ? "Codex" : s)
        .Distinct(StringComparer.OrdinalIgnoreCase).ToArray();
}

internal static class AppStorage
{
    internal static string Root => Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData), "VoiceDrop");
    internal static string Config => Path.Combine(Root, "settings.json");

    private static readonly JsonSerializerOptions Options = new()
    {
        WriteIndented = true, IgnoreReadOnlyProperties = true, Converters = { new JsonStringEnumConverter() }
    };

    internal static T Load<T>(string path) where T : class
    {
        using var stream = File.OpenRead(path);
        return JsonSerializer.Deserialize<T>(stream, Options) ?? throw new InvalidDataException("文件内容为空。");
    }

    internal static void Save<T>(string path, T value)
    {
        Directory.CreateDirectory(Path.GetDirectoryName(path)!);
        string temp = path + "." + Guid.NewGuid().ToString("N") + ".tmp";
        try
        {
            using (var stream = new FileStream(temp, FileMode.CreateNew, FileAccess.Write, FileShare.None))
            {
                JsonSerializer.Serialize(stream, value, Options);
                stream.Flush(true);
            }
            File.Move(temp, path, true);
        }
        finally { File.Delete(temp); }
    }
}

internal static class LoginStartup
{
    private const string Key = @"Software\Microsoft\Windows\CurrentVersion\Run";
    private const string Name = "VoiceDrop";
    private static string Command => $"\"{Environment.ProcessPath}\" --background";

    internal static string? Entry
    {
        get
        {
            using var key = Registry.CurrentUser.OpenSubKey(Key);
            return key?.GetValue(Name) as string;
        }
    }

    internal static bool Enabled => string.Equals(Entry, Command, StringComparison.OrdinalIgnoreCase);

    internal static void Set(bool enabled)
    {
        if (enabled == Enabled) return;
        Write(enabled ? Command : null);
    }

    internal static void Write(string? value)
    {
        using var key = Registry.CurrentUser.CreateSubKey(Key, writable: true);
        if (value == null) key.DeleteValue(Name, throwOnMissingValue: false);
        else key.SetValue(Name, value, RegistryValueKind.String);
    }
}
