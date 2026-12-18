using System.Runtime.InteropServices;
using Concentus;
using Concentus.Oggfile;
using VoiceDrop.Audio;
using Windows.Media.MediaProperties;
using Windows.Media.Transcoding;

const int Rate = 48_000;
const int Frequency = 997;
const int Frames = Rate * 2 + 7_333;

if (args is ["--capture-default-3s"])
{
    await InspectMicrophone();
    return;
}
if (args.Length != 0) throw new ArgumentException("不支持的参数。");

string folder = Path.Combine(AppContext.BaseDirectory, $"音频验证 {Guid.NewGuid():N}");
Directory.CreateDirectory(folder);
try
{
    CheckDevices();
    await CheckInactiveRecorderAsync();
    string input = Path.Combine(folder, "原始波形.wav");
    WriteTone(input);
    var original = File.ReadAllBytes(input);
    foreach (var format in Enum.GetValues<AudioFormat>())
    {
        string output = Path.Combine(folder, $"语音 片段.{format.ToString().ToLowerInvariant()}");
        await AudioEncoder.EncodeAsync(input, output, format, CancellationToken.None);
        File.Open(input, FileMode.Open, FileAccess.ReadWrite, FileShare.None).Dispose();
        File.Open(output, FileMode.Open, FileAccess.ReadWrite, FileShare.None).Dispose();
        if (format == AudioFormat.Wav)
        {
            Check(original.SequenceEqual(File.ReadAllBytes(output)), "WAV 副本与原文件不一致");
            InspectTone(output);
            Console.WriteLine("WAV 副本与原文件逐字节一致");
        }
        else if (format == AudioFormat.Ogg)
        {
            Check(new FileInfo(output).Length < original.Length / 15, "Opus 语音文件过大");
            InspectSamples(DecodeOpus(output, Frames));
        }
        else
        {
            await CheckCompressedAudioAsync(output, format);
        }
    }
    await CheckOpusBoundariesAsync(folder);
    await CheckFailuresAsync(input, folder);
    Check(original.SequenceEqual(File.ReadAllBytes(input)), "编码过程改动了原始 WAV");
    Console.WriteLine("通过全部离线验证，未打开采集流");
}
finally
{
    Directory.Delete(folder, recursive: true);
}

static void CheckDevices()
{
    var devices = AudioDevices.List();
    Check(devices.Count(x => x.IsDefault) <= 1, "默认设备重复");
    Check(devices.Select(x => x.Id).Distinct().Count() == devices.Count, "设备 ID 重复");
    using var enumerator = AudioDevices.CreateEnumerator();
    foreach (var device in devices)
    {
        Check(!string.IsNullOrWhiteSpace(device.Name) && !string.IsNullOrWhiteSpace(device.Id), "设备信息不完整");
        using var endpoint = AudioDevices.GetEndpoint(enumerator.Value, device.Id);
        Check(((CoreAudio.IMMEndpoint)endpoint.Value).GetDataFlow() == CoreAudio.Capture, "列表含播放设备");
        if (device.IsDefault)
        {
            using var selected = AudioDevices.GetEndpoint(enumerator.Value, "");
            Check(selected.Value.GetId() == device.Id, "空 ID 未选择系统默认设备");
        }
    }
    Console.WriteLine($"枚举到 {devices.Count} 个录音设备，其中 {devices.Count(x => x.IsDefault)} 个为默认设备");
}

static async Task InspectMicrophone()
{
    var file = Path.Combine(Path.GetTempPath(), $"VoiceDrop-Mic-{Guid.NewGuid():N}.wav");
    long packets = 0;
    float peak = 0;
    try
    {
        var device = AudioDevices.List().Single(x => x.IsDefault);
        Console.WriteLine($"测试设备 {device.Name}，仅采样三秒。");
        await using var capture = new MicrophoneRecorder();
        capture.Level += value => { peak = Math.Max(peak, value); packets++; };
        using var deadline = new CancellationTokenSource();
        await capture.StartAsync(null, file, deadline.Token);
        deadline.CancelAfter(TimeSpan.FromSeconds(3));
        await Task.Delay(3000);
        TimeSpan duration = await capture.StopAsync();
        long bytes = new FileInfo(file).Length;
        Console.WriteLine($"时长={duration.TotalSeconds:F3}s 字节={bytes} 峰值={peak:F7} 回调次数={packets}");
        Check(bytes > 44 && duration.TotalSeconds is > 2.6 and < 3.25 && packets > 0, "采集流没有返回预期的采样。");
        Console.WriteLine(peak > 0 ? "存在非零输入采样。" : "设备仅返回静音，未验证真人声。");
    }
    finally
    {
        File.Delete(file);
        Check(!File.Exists(file), "测试录音未清理。");
        Console.WriteLine("已确认测试录音不再存在。");
    }
}

static async Task CheckInactiveRecorderAsync()
{
    var recorder = new MicrophoneRecorder();
    Check(await recorder.StopAsync() == TimeSpan.Zero, "空闲状态的录音时长应为零");
    await recorder.DisposeAsync();
    await recorder.DisposeAsync();
}

static void WriteTone(string path)
{
    Check(Marshal.SizeOf<CoreAudio.WaveFormat>() == 18, "WAVEFORMATEX 大小错误");
    using var writer = new PcmWaveWriter(path);
    var samples = new short[Frames];
    for (int i = 0; i < samples.Length; i++)
        samples[i] = (short)(16_384 * Math.Sin(2 * Math.PI * Frequency * i / Rate));

    Check(writer.Append(samples.AsSpan(0, Rate)) == 0.5f, "峰值计算不正确");
    using (var snapshot = new FileStream(path, FileMode.Open, FileAccess.Read, FileShare.ReadWrite))
    {
        Span<byte> header = stackalloc byte[44];
        snapshot.ReadExactly(header);
        Check(BitConverter.ToInt32(header[40..]) == Rate * 2, "录音中的文件头未及时更新");
    }
    for (int i = Rate; i < samples.Length; i += 480)
        writer.Append(samples.AsSpan(i, Math.Min(480, samples.Length - i)));
    Check(writer.Duration.Ticks == (long)Frames * TimeSpan.TicksPerSecond / Rate, "帧数与录音时长不符");
    Console.WriteLine($"PCM 峰值和 WAV 长度检查通过，原音 {writer.Duration.TotalSeconds:F4} 秒");
}

static async Task CheckCompressedAudioAsync(string path, AudioFormat format)
{
    using var source = File.OpenRead(path);
    using var file = source.AsRandomAccessStream();
    var encoded = (await MediaEncodingProfile.CreateFromStreamAsync(file)).Audio;
    var subtype = format == AudioFormat.M4a ? MediaEncodingSubtypes.Aac : MediaEncodingSubtypes.Mp3;
    Console.WriteLine($"{format} 读取到 {encoded.Subtype}，{encoded.SampleRate} Hz，{encoded.ChannelCount} 声道，{encoded.Bitrate} bps");
    Check(string.Equals(encoded.Subtype, subtype, StringComparison.OrdinalIgnoreCase)
        && encoded.SampleRate == Rate && encoded.ChannelCount == 1, $"编码格式不符合 {subtype} 单声道 48 kHz");
    int expected = format == AudioFormat.M4a ? 96_000 : 128_000;
    Check(Math.Abs((long)encoded.Bitrate - expected) < expected * 0.1, "编码码率不正确");

    string decoded = path + ".wav";
    file.Seek(0);
    using (var output = File.Create(decoded))
    using (var destination = output.AsRandomAccessStream())
    {
        var profile = MediaEncodingProfile.CreateWav(AudioEncodingQuality.High);
        profile.Audio = AudioEncodingProperties.CreatePcm(Rate, 1, 16);
        var prepared = await new MediaTranscoder().PrepareStreamTranscodeAsync(file, destination, profile);
        Check(prepared.CanTranscode, $"系统不能解码 {format}，原因是 {prepared.FailureReason}");
        await prepared.TranscodeAsync();
    }
    InspectTone(decoded);
}

static short[] DecodeOpus(string path, int samples)
{
    using var input = File.OpenRead(path);
    Span<byte> head = stackalloc byte[47];
    input.ReadExactly(head);
    Check(head.StartsWith("OggS"u8) && head[28..].StartsWith("OpusHead"u8)
        && head[37] == 1 && BitConverter.ToInt32(head[40..]) == Rate, "应为 Ogg Opus 单声道 48 kHz");
    int skip = BitConverter.ToUInt16(head[38..]);
    Check(skip > 0, "未标记 Opus 编码延迟");
    input.Position = 0;
    using var decoder = OpusCodecFactory.CreateDecoder(Rate, 1);
    var reader = new OpusOggReadStream(decoder, input);
    try
    {
        var pcm = new List<short>();
        while (reader.HasNextPacket)
        {
            var packet = reader.DecodeNextPacket() ?? throw new InvalidDataException(reader.LastError ?? "Opus 含空包");
            pcm.AddRange(packet);
        }
        Check(reader.LastError == null && reader.GranuleCount == samples + skip, "Opus 结束位置错误");
        Check(pcm.Count - reader.GranuleCount is >= 0 and < 960, "Opus 尾帧缺失或多补了一帧");
        return CollectionsMarshal.AsSpan(pcm).Slice(skip, samples).ToArray();
    }
    finally { reader.Close(); }
}

static async Task CheckOpusBoundariesAsync(string folder)
{
    // 每页一秒、每帧 20 ms，编码器延迟 312 个采样。覆盖整页前后和最短录音。
    foreach (int length in new[] { Rate * 3 / 10, Rate - 313, Rate - 312, Rate - 311, Rate - 1, Rate })
    {
        string path = Path.Combine(folder, $"尾音-{length}.wav");
        var samples = new short[length];
        for (int i = length - 480; i < length; i++)
            samples[i] = (short)(16000 * Math.Sin(2 * Math.PI * Frequency * i / Rate));
        using (var writer = new PcmWaveWriter(path)) writer.Append(samples);
        string output = Path.ChangeExtension(path, ".ogg");
        await AudioEncoder.EncodeAsync(path, output, AudioFormat.Ogg, CancellationToken.None);
        var decoded = DecodeOpus(output, length);
        Check(decoded[^240..].Any(value => Math.Abs((int)value) > 1000), $"Opus 丢失尾音，长度 {length}");
    }
    Console.WriteLine("Opus 整帧、跨页与尾音验证通过");
}

static void InspectTone(string path)
{
    using var stream = File.OpenRead(path);
    using var reader = new BinaryReader(stream);
    Check(reader.ReadUInt32() == 0x46464952 && reader.ReadUInt32() + 8L == stream.Length, "RIFF 文件长度错误");
    Check(reader.ReadUInt32() == 0x45564157, "未识别到 WAVE");
    while (stream.Position + 8 <= stream.Length)
    {
        uint id = reader.ReadUInt32();
        int size = reader.ReadInt32();
        Check(size >= 0 && stream.Position + size <= stream.Length, "音频块不完整");
        if (id != 0x61746164)
        {
            stream.Position += size + (size & 1);
            continue;
        }
        InspectSamples(MemoryMarshal.Cast<byte, short>(reader.ReadBytes(size)));
        return;
    }
    throw new InvalidDataException("解码后没有音频数据");
}

static void InspectSamples(ReadOnlySpan<short> pcm)
{
    Check(pcm.Length >= Frames - Rate / 100 && pcm.Length < Frames + Rate * 8 / 100, "解码时长偏差过大");
    int first = 0;
    int last = pcm.Length - 1;
    while (first < pcm.Length && Math.Abs((int)pcm[first]) < 1_000)
        first++;
    while (last > first && Math.Abs((int)pcm[last]) < 1_000)
        last--;
    Check(last - first + 1 >= Frames - Rate * 15 / 1000, "解码后有效声音的尾部丢失");
    var middle = pcm.Slice(Rate / 2, Rate);
    int crossings = 0;
    double squares = 0;
    for (int i = 1; i < middle.Length; i++)
    {
        if (middle[i - 1] <= 0 && middle[i] > 0)
            crossings++;
        squares += middle[i] * middle[i];
    }
    double rms = Math.Sqrt(squares / middle.Length) / 32768;
    Check(Math.Abs(crossings - Frequency) <= 2 && rms is > 0.25 and < 0.45, "解码音调或幅度异常");
    Console.WriteLine($"解码时长 {pcm.Length / (double)Rate:F4} 秒，频率约 {crossings} Hz，均方根 {rms:F3}");
}

static async Task CheckFailuresAsync(string input, string folder)
{
    string output = Path.Combine(folder, "取消.wav");
    await ExpectAsync<OperationCanceledException>(() =>
        AudioEncoder.EncodeAsync(input, output, AudioFormat.Wav, new CancellationToken(true)));
    string bad = Path.Combine(folder, "截断.wav");
    File.WriteAllBytes(bad, File.ReadAllBytes(input)[..46]);
    await ExpectAsync<InvalidDataException>(() =>
        AudioEncoder.EncodeAsync(bad, output, AudioFormat.Wav, CancellationToken.None));
    string empty = Path.Combine(folder, "空录音.wav");
    new PcmWaveWriter(empty).Dispose();
    await ExpectAsync<InvalidDataException>(() =>
        AudioEncoder.EncodeAsync(empty, output, AudioFormat.M4a, CancellationToken.None));
    await ExpectAsync<FileNotFoundException>(() =>
        AudioEncoder.EncodeAsync(Path.Combine(folder, "不存在.wav"), output, AudioFormat.Mp3, CancellationToken.None));
    await ExpectAsync<ArgumentOutOfRangeException>(() =>
        AudioEncoder.EncodeAsync(input, output, (AudioFormat)999, CancellationToken.None));
    string unsupported = Path.Combine(folder, "低采样率.wav");
    byte[] lowRate = File.ReadAllBytes(input);
    BitConverter.TryWriteBytes(lowRate.AsSpan(24), 24_000);
    BitConverter.TryWriteBytes(lowRate.AsSpan(28), 48_000);
    File.WriteAllBytes(unsupported, lowRate);
    await ExpectAsync<InvalidDataException>(() =>
        AudioEncoder.EncodeAsync(unsupported, output, AudioFormat.Ogg, CancellationToken.None));
    Check(!File.Exists(output), "取消或无效输入留下了成品");

    File.WriteAllBytes(output, [1, 2, 3]);
    await ExpectAsync<IOException>(() =>
        AudioEncoder.EncodeAsync(input, output, AudioFormat.Wav, CancellationToken.None));
    await ExpectAsync<IOException>(() =>
        AudioEncoder.EncodeAsync(input, input, AudioFormat.Wav, CancellationToken.None));
    Check(File.ReadAllBytes(output).AsSpan().SequenceEqual(new byte[] { 1, 2, 3 }), "覆盖了已有文件");
    Check(!Directory.EnumerateFiles(folder, ".*").Any(), "失败后未清理临时文件");
    using var writer = new PcmWaveWriter(Path.Combine(folder, "边界.wav"));
    Check(writer.Append([0, 0]) == 0 && writer.Append([short.MinValue, short.MaxValue]) == 1, "电平边界错误");
    Console.WriteLine("取消、截断、空录音、缺失文件、格式错误、覆盖保护、临时文件清理和电平边界检查通过");
}

static async Task ExpectAsync<T>(Func<Task> operation) where T : Exception
{
    try
    {
        await operation();
    }
    catch (T)
    {
        return;
    }
    throw new InvalidOperationException($"没有收到预期的 {typeof(T).Name} 异常");
}

static void Check(bool passed, string message)
{
    if (!passed)
        throw new InvalidDataException(message);
}
