using System.Runtime.InteropServices;
using static VoiceDrop.Audio.CoreAudio;

namespace VoiceDrop.Audio;

public record CaptureDevice(string Id, string Name, bool IsDefault);

public static class AudioDevices
{
    private static readonly PropertyKey FriendlyName = new(new("A45C254E-DF1C-4EFD-8020-67D146A850E0"), 14);

    public static IReadOnlyList<CaptureDevice> List()
    {
        using var enumerator = CreateEnumerator();
        using var endpoints = new ComScope<IMMDeviceCollection>(
            enumerator.Value.EnumAudioEndpoints(Capture, Active));
        var count = endpoints.Value.GetCount();
        var devices = new List<CaptureDevice>((int)count);
        string? defaultId;
        try
        {
            using var endpoint = GetEndpoint(enumerator.Value, null);
            defaultId = endpoint.Value.GetId();
        }
        catch (COMException ex) when (ex.HResult == unchecked((int)0x80070490))
        {
            // 系统没有默认录音设备时，用户仍可选择列表中的可用设备。
            defaultId = null;
        }

        for (uint i = 0; i < count; i++)
        {
            using var endpoint = new ComScope<IMMDevice>(endpoints.Value.Item(i));
            string id = endpoint.Value.GetId();
            devices.Add(new(id, ReadName(endpoint.Value) ?? id, id == defaultId));
        }
        return devices;
    }

    internal static ComScope<IMMDeviceEnumerator> CreateEnumerator() =>
        new((IMMDeviceEnumerator)new MMDeviceEnumerator());

    internal static ComScope<IMMDevice> GetEndpoint(IMMDeviceEnumerator enumerator, string? id) =>
        new(string.IsNullOrWhiteSpace(id)
            ? enumerator.GetDefaultAudioEndpoint(Capture, ConsoleRole)
            : enumerator.GetDevice(id));

    private static string? ReadName(IMMDevice device)
    {
        using var properties = new ComScope<IPropertyStore>(device.OpenPropertyStore(0));
        properties.Value.GetValue(FriendlyName, out var value);
        try
        {
            return value.Type == (ushort)VarEnum.VT_LPWSTR ? Marshal.PtrToStringUni(value.Pointer) : null;
        }
        finally
        {
            Marshal.ThrowExceptionForHR(PropVariantClear(ref value));
        }
    }
}
