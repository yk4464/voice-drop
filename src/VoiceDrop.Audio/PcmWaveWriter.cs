using System.Runtime.InteropServices;

namespace VoiceDrop.Audio;

internal sealed class PcmWaveWriter : IDisposable
{
    internal const int SampleRate = 48_000;
    private const int BytesPerSecond = SampleRate * sizeof(short);
    private const int HeaderSize = 44;
    private readonly FileStream _file;
    private long _bytes;
    private long _savedBytes;

    internal static CoreAudio.WaveFormat Format => new()
    {
        FormatTag = 1,
        Channels = 1,
        SamplesPerSecond = SampleRate,
        BytesPerSecond = BytesPerSecond,
        BlockAlign = sizeof(short),
        BitsPerSample = 16
    };

    public PcmWaveWriter(string path)
    {
        _file = new FileStream(path, FileMode.CreateNew, FileAccess.Write, FileShare.Read);
        try
        {
            WriteHeader();
        }
        catch
        {
            _file.Dispose();
            throw;
        }
    }

    public TimeSpan Duration => TimeSpan.FromTicks(_bytes * TimeSpan.TicksPerSecond / BytesPerSecond);

    public float Append(ReadOnlySpan<short> samples)
    {
        var bytes = MemoryMarshal.AsBytes(samples);
        if (_bytes + bytes.Length > uint.MaxValue - (HeaderSize - 8))
            throw new IOException("录音达到 WAV 格式的文件大小上限。");

        _file.Write(bytes);
        _bytes += bytes.Length;
        // 意外退出时，已回填长度的部分仍可直接播放。
        if (_bytes - _savedBytes >= BytesPerSecond)
            WriteHeader();

        int peak = 0;
        foreach (short sample in samples)
            peak = Math.Max(peak, Math.Abs((int)sample));
        return peak / 32768f;
    }

    private void WriteHeader()
    {
        Span<byte> header = stackalloc byte[HeaderSize];
        "RIFF"u8.CopyTo(header);
        BitConverter.TryWriteBytes(header[4..], (uint)(_bytes + HeaderSize - 8));
        "WAVEfmt "u8.CopyTo(header[8..]);
        BitConverter.TryWriteBytes(header[16..], 16);
        // PCM 的 fmt 块只存 WAVEFORMATEX 的前 16 字节，不含额外长度字段。
        var format = Format;
        MemoryMarshal.Write(header[20..], in format);
        "data"u8.CopyTo(header[36..]);
        BitConverter.TryWriteBytes(header[40..], (uint)_bytes);
        _file.Position = 0;
        _file.Write(header);
        _file.Flush();
        _file.Position = HeaderSize + _bytes;
        _savedBytes = _bytes;
    }

    public void Dispose()
    {
        using (_file)
        {
            if (_savedBytes != _bytes)
                WriteHeader();
        }
    }
}
