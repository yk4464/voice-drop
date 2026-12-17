using System.Runtime.InteropServices;

namespace VoiceDrop.Audio;

internal static class CoreAudio
{
    internal const int Capture = 1;
    internal const int ConsoleRole = 0;
    internal const uint Active = 1;
    internal const uint InProcessServer = 1;
    internal const int Shared = 0;
    internal const uint EventCallback = 0x00040000;
    internal const uint AutoConvertPcm = 0x80000000;
    internal const uint SrcDefaultQuality = 0x08000000;
    internal const uint Silent = 0x2;

    [DllImport("ole32.dll")]
    internal static extern int PropVariantClear(ref PropVariant value);

    [StructLayout(LayoutKind.Sequential)]
    internal readonly struct PropertyKey(Guid format, uint id)
    {
        public readonly Guid Format = format;
        public readonly uint Id = id;
    }

    [StructLayout(LayoutKind.Explicit, Size = 24)]
    internal struct PropVariant
    {
        [FieldOffset(0)] public ushort Type;
        [FieldOffset(8)] public nint Pointer;
    }

    [StructLayout(LayoutKind.Sequential, Pack = 2)]
    internal struct WaveFormat
    {
        public ushort FormatTag;
        public ushort Channels;
        public uint SamplesPerSecond;
        public uint BytesPerSecond;
        public ushort BlockAlign;
        public ushort BitsPerSample;
        public ushort ExtraSize;
    }

    // 每次获取的 COM 接口只释放一次，采集相关的接口在同一线程获取和释放。
    internal sealed class ComScope<T>(T value) : IDisposable where T : class
    {
        public T Value { get; } = value;
        public void Dispose() => Marshal.ReleaseComObject(Value);
    }

    [ComImport, Guid("BCDE0395-E52F-467C-8E3D-C4579291692E")]
    internal class MMDeviceEnumerator;

    // 接口方法按 Windows SDK 虚表顺序声明，HRESULT 由运行时转换为异常。
    [ComImport, Guid("A95664D2-9614-4F35-A746-DE8DB63617E6"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    internal interface IMMDeviceEnumerator
    {
        IMMDeviceCollection EnumAudioEndpoints(int flow, uint state);
        IMMDevice GetDefaultAudioEndpoint(int flow, int role);
        IMMDevice GetDevice([MarshalAs(UnmanagedType.LPWStr)] string id);
    }

    [ComImport, Guid("0BD7A1BE-7A1A-44DB-8397-CC5392387B5E"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    internal interface IMMDeviceCollection
    {
        uint GetCount();
        IMMDevice Item(uint index);
    }

    [ComImport, Guid("D666063F-1587-4E43-81F1-B948E807363F"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    internal interface IMMDevice
    {
        IAudioClient Activate(in Guid iid, uint context, nint parameters);
        IPropertyStore OpenPropertyStore(uint access);
        [return: MarshalAs(UnmanagedType.LPWStr)] string GetId();
    }

    [ComImport, Guid("1BE09788-6894-4089-8586-9A2A6C265AC5"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    internal interface IMMEndpoint
    {
        int GetDataFlow();
    }

    [ComImport, Guid("886D8EEB-8CF2-4446-8D02-CDBA1DBDCF99"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    internal interface IPropertyStore
    {
        uint GetCount();
        void GetAt(uint index, out PropertyKey key);
        void GetValue(in PropertyKey key, out PropVariant value);
    }

    [ComImport, Guid("1CB9AD4C-DBFA-4C32-B178-C2F568A703B2"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    internal interface IAudioClient
    {
        void Initialize(int mode, uint flags, long duration, long period, in WaveFormat format, nint session);
        uint GetBufferSize();
        long GetStreamLatency();
        uint GetCurrentPadding();
        [PreserveSig] int IsFormatSupported(int mode, in WaveFormat format, out nint closest);
        nint GetMixFormat();
        void GetDevicePeriod(out long defaultPeriod, out long minimumPeriod);
        void Start();
        void Stop();
        void Reset();
        void SetEventHandle(nint handle);
        IAudioCaptureClient GetService(in Guid iid);
    }

    [ComImport, Guid("C8ADBD64-E71E-48A0-A4DE-185C395CD317"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    internal interface IAudioCaptureClient
    {
        void GetBuffer(out nint data, out uint frames, out uint flags, nint devicePosition, nint qpcPosition);
        void ReleaseBuffer(uint frames);
        uint GetNextPacketSize();
    }
}
