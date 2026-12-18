using System.Buffers.Binary;
using System.Runtime.InteropServices;
using Concentus;
using Concentus.Enums;
using Concentus.Oggfile;

namespace VoiceDrop.Audio;

internal static class OggOpusEncoder
{
    static OggOpusEncoder() => OpusCodecFactory.AttemptToUseNativeLibrary = false;

    public static void Encode(Stream source, Stream output, long sampleCount, CancellationToken token)
    {
        using var encoder = OpusCodecFactory.CreateEncoder(PcmWaveWriter.SampleRate, 1, OpusApplication.OPUS_APPLICATION_VOIP);
        encoder.Bitrate = 24_000;
        encoder.SignalType = OpusSignal.OPUS_SIGNAL_VOICE;
        // 单声道口述把码率留给 8 kHz 以内的语音，输入仍直接使用 48 kHz PCM。
        encoder.MaxBandwidth = OpusBandwidth.OPUS_BANDWIDTH_WIDEBAND;
        encoder.UseVBR = true;
        encoder.UseConstrainedVBR = false;
        encoder.Complexity = 5;

        var writer = new OpusOggWriteStream(encoder, output, leaveOpen: true)
        {
            MaxAudioLengthPerPage = TimeSpan.FromSeconds(1)
        };
        var samples = new short[PcmWaveWriter.SampleRate / 10];
        for (long remaining = sampleCount; remaining > 0;)
        {
            token.ThrowIfCancellationRequested();
            int count = (int)Math.Min(remaining, samples.Length);
            source.ReadExactly(MemoryMarshal.AsBytes(samples.AsSpan(0, count)));
            writer.WriteSamples(samples, 0, count);
            remaining -= count;
        }

        // 编码器仍缓存了最后一段声音。Finish 至少补一个采样，恰好整帧时避免多写一帧。
        int delay = encoder.Lookahead;
        Array.Clear(samples, 0, delay);
        writer.WriteSamples(samples, 0, delay - 1);
        long lastPage = output.Position;
        writer.Finish();
        FinalizePages(output, lastPage, delay, sampleCount);
    }

    private static void FinalizePages(Stream output, long lastPage, int delay, long sampleCount)
    {
        // Concentus.Oggfile 1.0.7 将 pre-skip 写为零，另写一个空的结束包。
        // 按 RFC 7845 标明编码延迟，在最后一个音频页标记结束并裁掉补齐的静音。
        const int pageHeader = 27 + 1; // 单个短包的页头和一个长度字节
        Span<byte> head = stackalloc byte[pageHeader + 19];
        output.Position = 0;
        output.ReadExactly(head);
        if (!head[pageHeader..].StartsWith("OpusHead"u8))
            throw new InvalidDataException("缺少 Opus 标识头。");
        BinaryPrimitives.WriteUInt16LittleEndian(head[(pageHeader + 10)..], checked((ushort)delay));
        WritePage(output, 0, head);

        var tail = new byte[checked((int)(output.Length - lastPage))];
        output.Position = lastPage;
        output.ReadExactly(tail);
        var page = tail.AsSpan(0, tail.Length - pageHeader);
        var end = tail.AsSpan(page.Length);
        if (!page.StartsWith("OggS"u8) || !end.StartsWith("OggS"u8) || end[5] != 4 || end[26] != 1 || end[27] != 0)
            throw new InvalidDataException("Ogg 结束页格式异常。");
        page[5] |= 4;
        BinaryPrimitives.WriteInt64LittleEndian(page[6..], sampleCount + delay);
        WritePage(output, lastPage, page);
        output.SetLength(output.Position);
    }

    private static void WritePage(Stream output, long offset, Span<byte> page)
    {
        // Ogg CRC 使用正向多项式，初始值和最终异或值均为零。
        var checksum = page.Slice(22, 4);
        checksum.Clear();
        uint crc = 0;
        foreach (byte value in page)
        {
            crc ^= (uint)value << 24;
            for (int bit = 0; bit < 8; bit++)
                crc = (crc << 1) ^ ((crc & 0x80000000) == 0 ? 0u : 0x04C11DB7u);
        }
        BinaryPrimitives.WriteUInt32LittleEndian(checksum, crc);
        output.Position = offset;
        output.Write(page);
    }
}
