using Windows.Media.MediaProperties;
using Windows.Media.Transcoding;

namespace VoiceDrop.Audio;

public enum AudioFormat { M4a, Mp3, Wav, Ogg }

public static class AudioEncoder
{
    public static Task EncodeAsync(string inputWavePath, string outputPath, AudioFormat format, CancellationToken token)
    {
        ArgumentException.ThrowIfNullOrWhiteSpace(inputWavePath);
        ArgumentException.ThrowIfNullOrWhiteSpace(outputPath);
        if (!Enum.IsDefined(format))
            throw new ArgumentOutOfRangeException(nameof(format));
        return Task.Run(() => EncodeCoreAsync(Path.GetFullPath(inputWavePath),
            Path.GetFullPath(outputPath), format, token), token);
    }

    private static async Task EncodeCoreAsync(string input, string output, AudioFormat format, CancellationToken token)
    {
        using var source = File.OpenRead(input);
        var wave = ReadWave(source);
        token.ThrowIfCancellationRequested();

        // 先写同目录临时文件，成功关闭后再改名。任何失败都保留原始 WAV。
        string staging = Path.Combine(Path.GetDirectoryName(output)!,
            $".{Guid.NewGuid():N}.{format.ToString().ToLowerInvariant()}");
        var destination = new FileStream(staging, FileMode.CreateNew, FileAccess.ReadWrite, FileShare.None);
        try
        {
            using (destination)
            {
                if (format == AudioFormat.Wav)
                    await source.CopyToAsync(destination, token).ConfigureAwait(false);
                else if (format == AudioFormat.Ogg)
                {
                    if (wave.Format is not { FormatTag: 1, Channels: 1, SamplesPerSecond: PcmWaveWriter.SampleRate,
                        BitsPerSample: 16, BlockAlign: sizeof(short) })
                        throw new InvalidDataException("Opus 需要 48 kHz、16 位的单声道 PCM 录音。");
                    source.Position = wave.DataOffset;
                    OggOpusEncoder.Encode(source, destination, wave.DataSize / sizeof(short), token);
                }
                else if (format == AudioFormat.Mp3 && wave.IsPcm)
                {
                    using var padded = new Mp3WaveInput(source, wave.DataOffset, wave.DataSize, wave.Format);
                    await TranscodeAsync(padded, destination, format, token).ConfigureAwait(false);
                }
                else
                    await TranscodeAsync(source, destination, format, token).ConfigureAwait(false);
            }

            token.ThrowIfCancellationRequested();
            if (format == AudioFormat.Mp3 && wave.IsPcm)
                Mp3WaveInput.LimitPadding(staging, wave.DataSize, wave.Format);
            if (new FileInfo(staging).Length == 0)
                throw new InvalidDataException("系统编码器没有输出音频。");
            token.ThrowIfCancellationRequested();
            File.Move(staging, output);
        }
        catch
        {
            File.Delete(staging);
            throw;
        }
    }

    private static async Task TranscodeAsync(Stream input, FileStream output, AudioFormat format, CancellationToken token)
    {
        using var source = input.AsRandomAccessStream();
        using var destination = output.AsRandomAccessStream();
        var profile = format == AudioFormat.M4a
            ? MediaEncodingProfile.CreateM4a(AudioEncodingQuality.High)
            : MediaEncodingProfile.CreateMp3(AudioEncodingQuality.High);
        profile.Audio = format == AudioFormat.M4a
            ? AudioEncodingProperties.CreateAac(PcmWaveWriter.SampleRate, 1, 96_000)
            : AudioEncodingProperties.CreateMp3(PcmWaveWriter.SampleRate, 1, Mp3WaveInput.Bitrate);

        var transcoder = new MediaTranscoder();
        var prepared = await transcoder.PrepareStreamTranscodeAsync(source, destination, profile)
            .AsTask(token).ConfigureAwait(false);
        if (!prepared.CanTranscode)
            throw new InvalidOperationException($"系统无法编码为 {format}，原因是 {prepared.FailureReason}。");
        await prepared.TranscodeAsync().AsTask(token).ConfigureAwait(false);
    }

    private readonly record struct WaveData(long DataOffset, uint DataSize, CoreAudio.WaveFormat Format)
    {
        public bool IsPcm => Format.FormatTag is 1 or 3 or 0xFFFE;
    }

    private static WaveData ReadWave(FileStream input)
    {
        Span<byte> header = stackalloc byte[12];
        if (input.Length < header.Length)
            throw new InvalidDataException("WAV 文件头不完整。");
        input.ReadExactly(header);
        long end = BitConverter.ToUInt32(header[4..]) + 8L;
        if (!header.StartsWith("RIFF"u8) || !header[8..].SequenceEqual("WAVE"u8) || end > input.Length)
            throw new InvalidDataException("WAV 文件头无效或文件被截断。");

        // 系统生成的 WAV 可能含有附加块，不能假定音频从第 44 字节后开始。
        CoreAudio.WaveFormat format = default;
        Span<byte> fmt = stackalloc byte[18];
        while (input.Position + 8 <= end)
        {
            input.ReadExactly(header[..8]);
            uint size = BitConverter.ToUInt32(header[4..]);
            if (input.Position + size > end)
                break;
            if (header.StartsWith("fmt "u8) && size >= 16)
            {
                fmt.Clear();
                input.ReadExactly(fmt[..16]);
                format = System.Runtime.InteropServices.MemoryMarshal.Read<CoreAudio.WaveFormat>(fmt);
                if (format.Channels == 0 || format.SamplesPerSecond == 0 || format.BlockAlign == 0)
                    throw new InvalidDataException("WAV 格式参数无效。");
                size -= 16;
            }
            else if (format.FormatTag != 0 && header.StartsWith("data"u8) && size > 0)
            {
                var wave = new WaveData(input.Position, size, format);
                if (wave.IsPcm && size % format.BlockAlign != 0)
                    throw new InvalidDataException("WAV 中含有残缺的采样帧。");
                input.Position = 0;
                return wave;
            }
            input.Position += size + (size & 1L);
        }
        throw new InvalidDataException("WAV 缺少有效的音频数据。");
    }
}
