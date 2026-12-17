namespace VoiceDrop.Audio;

// 系统 MP3 编码器在输入结束时可能丢弃尚未输出的最后一批采样。
// 只给编码器提供补齐的视图，不改录音文件，也不把整段录音复制到内存。
internal sealed class Mp3WaveInput(Stream input, long dataOffset, uint dataSize, CoreAudio.WaveFormat format) : Stream
{
    private const int SamplesPerFrame = 1152;
    private const int SampleRate = PcmWaveWriter.SampleRate;
    internal const int Bitrate = 128_000;
    private const int BytesPerFrame = SamplesPerFrame * (Bitrate / 8) / SampleRate;
    private readonly long _dataEnd = dataOffset + dataSize;
    private readonly long _padding = (long)format.SamplesPerSecond * 5 * SamplesPerFrame / SampleRate * format.BlockAlign;

    public override bool CanRead => true;
    public override bool CanSeek => true;
    public override bool CanWrite => false;
    public override long Length => _dataEnd + _padding;
    public override long Position { get; set; }

    public override int Read(byte[] buffer, int offset, int count) => Read(buffer.AsSpan(offset, count));

    public override int Read(Span<byte> buffer)
    {
        int count = (int)Math.Clamp(Length - Position, 0, buffer.Length);
        if (count == 0)
            return 0;
        var block = buffer[..count];
        int original = (int)Math.Clamp(_dataEnd - Position, 0, count);
        if (original > 0)
        {
            input.Position = Position;
            input.ReadExactly(block[..original]);
        }
        block[original..].Fill(format.BitsPerSample == 8 ? (byte)128 : (byte)0);
        PatchSize(block, 4, Length - 8);
        PatchSize(block, dataOffset - 4, Length - dataOffset);
        Position += count;
        return count;
    }

    private void PatchSize(Span<byte> block, long offset, long size)
    {
        // 系统按任意位置和长度读取，长度字段可能跨越两次读取。
        if (offset >= Position + block.Length || offset + 4 <= Position)
            return;
        Span<byte> bytes = stackalloc byte[4];
        BitConverter.TryWriteBytes(bytes, checked((uint)size));
        int start = (int)Math.Max(0, offset - Position);
        int skip = (int)Math.Max(0, Position - offset);
        bytes.Slice(skip, Math.Min(4 - skip, block.Length - start)).CopyTo(block[start..]);
    }

    public override long Seek(long offset, SeekOrigin origin)
    {
        long start = origin switch
        {
            SeekOrigin.Begin => 0,
            SeekOrigin.Current => Position,
            SeekOrigin.End => Length,
            _ => throw new ArgumentOutOfRangeException(nameof(origin))
        };
        long position = checked(start + offset);
        return Position = position >= 0 ? position : throw new IOException("不能定位到音频起点之前。");
    }

    public override void Flush() { }
    public override void SetLength(long value) => throw new NotSupportedException();
    public override void Write(byte[] buffer, int offset, int count) => throw new NotSupportedException();

    internal static void LimitPadding(string path, uint size, CoreAudio.WaveFormat wave)
    {
        // MPEG-1 Layer III 每帧 1152 个采样。保留两帧容纳编解码延迟，只裁掉额外的补齐帧。
        long samples = (long)size * SampleRate / wave.BlockAlign / wave.SamplesPerSecond;
        long frames = (samples + SamplesPerFrame - 1) / SamplesPerFrame + 2;
        using var file = File.Open(path, FileMode.Open, FileAccess.ReadWrite, FileShare.None);
        Span<byte> header = stackalloc byte[10];
        file.ReadExactly(header);
        long start = 0;
        if (header.StartsWith("ID3"u8))
        {
            if (header[5] != 0)
                return;
            start = 10 + (header[6] << 21) + (header[7] << 14) + (header[8] << 7) + header[9];
        }

        long limit = start + frames * BytesPerFrame;
        if (file.Length <= limit || (file.Length - start) % BytesPerFrame != 0)
            return;
        for (long pos = limit; pos < file.Length; pos += BytesPerFrame)
        {
            file.Position = pos;
            file.ReadExactly(header[..4]);
            // 只对无填充字节的 48 kHz、128 kbps 单声道固定码率帧做裁剪。
            if (header[0] != 0xFF || (header[1] & 0xFE) != 0xFA ||
                (header[2] & 0xFE) != 0x94 || (header[3] & 0xC0) != 0xC0)
                return;
        }
        file.SetLength(limit);
    }
}
