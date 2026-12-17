using System.Diagnostics;
using System.Windows.Automation;

namespace VoiceDrop.Delivery;

public enum DeliveryStatus { Copied, Attached, Unconfirmed, SubmitRequested, Submitted, Failed }

public sealed record DeliveryResult(DeliveryStatus Status, string Message, bool ClipboardRestored = false);

public static class AttachmentDelivery
{
    private static readonly TimeSpan ReadTimeout = TimeSpan.FromSeconds(1.8);

    public static async Task<ComposerFocus?> CaptureAsync(WindowTarget window)
    {
        if (!window.IsCodex || !window.IsCurrent) return null;
        try { return await Task.Run(() => CodexComposer.Capture(window)).WaitAsync(ReadTimeout).ConfigureAwait(false); }
        catch (TimeoutException) { return null; }
    }

    private static async Task<Observation?> Observe(ComposerFocus focus, string name)
    {
        if (!focus.Window.IsCurrent) return null;
        try
        {
            var item = await Task.Run(() => CodexComposer.Read(focus.Window, name)).WaitAsync(ReadTimeout).ConfigureAwait(false);
            return focus.Matches(item?.Focus) ? item : null;
        }
        catch (TimeoutException) { return null; }
    }

    public static Task<DeliveryResult> DeliverAsync(string file, ComposerFocus? original, bool autoSend,
        Func<bool>? targetUnchanged = null, bool probe = false, CancellationToken cancellation = default) =>
        Task.Run(() => Run(file, original, autoSend && !probe, targetUnchanged, probe, cancellation), cancellation);

    private static async Task<DeliveryResult> Run(string file, ComposerFocus? original, bool autoSend,
        Func<bool>? targetUnchanged, bool probe, CancellationToken cancellation)
    {
        var name = Path.GetFileName(file);
        bool Safe() => !cancellation.IsCancellationRequested && (targetUnchanged?.Invoke() ?? true);
        uint sequence = FileClipboard.Sequence;
        var before = original == null || !Safe() ? null : await Observe(original, name);
        if (before is { RemoveFound: true } or { NameFound: true })
            return new(DeliveryStatus.Unconfirmed, "同名附件已在草稿中，请检查");
        string copied = "文件已复制";
        if (original == null)
        {
            if (targetUnchanged?.Invoke() == true) copied = "未识别输入框，已复制";
        }
        else if (before == null)
            copied = Safe() ? "未确认原输入框，已复制" : "焦点已变化，已复制";
        else if (before.Focus.HasSelection)
        {
            copied = "输入框有选区，已复制";
            before = null;
        }
        else
        {
            for (int i = 0; i < 25 && !PasteKeys.Ready && Safe(); i++) await Task.Delay(40, cancellation);
            if (!PasteKeys.Ready || !Safe())
            {
                copied = Safe() ? "按键未松开，已复制" : "焦点已变化，已复制";
                before = null;
            }
        }

        if (probe && (before is not { Focus.Empty: true } || !Safe()))
            return new(DeliveryStatus.Failed, "测试仅允许使用聚焦的空白对话框");
        cancellation.ThrowIfCancellationRequested();

        using var clip = FileClipboard.Copy(file, before != null, sequence, probe);
        if (before == null || original == null)
            return new(DeliveryStatus.Copied, copied);

        bool restored = false;
        try
        {
            var current = await Observe(original, name);
            if (!clip.IsCurrent) return new(DeliveryStatus.Failed, "剪贴板已变化，录音已保存");
            if (!Safe() || current == null || current.Focus.HasSelection || (probe && !current.Focus.Empty)
                || current.NameFound || current.RemoveFound || !PasteKeys.TryPaste(original.Window, clip))
                return new(DeliveryStatus.Copied, "已复制，请手动粘贴");

            bool recovered = original.Recovered || before.Focus.Recovered || current.Focus.Recovered;
            var timer = Stopwatch.StartNew();
            int stable = 0;
            while (timer.Elapsed < TimeSpan.FromSeconds(5))
            {
                await Task.Delay(110, cancellation);
                current = await Observe(original, name);
                if (current == null || !Safe() || current.Failed) break;
                recovered |= current.Focus.Recovered;
                stable = current.Confirmed ? stable + 1 : 0;
                if (stable < 2) continue;
                restored = Restore(clip);
                if (!autoSend)
                    return new(DeliveryStatus.Attached, "附件已就绪", restored);
                if (recovered || !original.Empty || !before.Focus.Empty || !current.Focus.Empty || current.OtherAttachments
                    || current.SendButton == null || !Safe())
                    return new(DeliveryStatus.Attached, "请手动发送", restored);

                return await TrySubmit(original, name, restored, Safe, cancellation);
            }
            return new(DeliveryStatus.Unconfirmed, "未确认附件，请检查草稿");
        }
        finally
        {
            if (probe && !restored) Restore(clip);
        }
    }

    private static bool Restore(FileClipboard clip)
    {
        try { return clip.Restore(); }
        catch (Exception ex) when (ex is IOException or System.ComponentModel.Win32Exception)
        {
            Trace.TraceWarning("剪贴板还原失败：{0}", ex.Message);
            return false;
        }
    }

    private static async Task<DeliveryResult> TrySubmit(ComposerFocus original, string name, bool restored,
        Func<bool> safe, CancellationToken cancellation)
    {
        // 只操作当前草稿内唯一的发送控件。不识别排队、停止、引导按钮，也不回退到按回车。
        var check = await Observe(original, name);
        if (check is not { Confirmed: true, OtherAttachments: false, Focus.Empty: true, Focus.HasSelection: false, Focus.Recovered: false }
            || check.SendButton == null || !safe() || !PasteKeys.Ready || !original.Window.IsCurrent)
            return new(DeliveryStatus.Attached, "附件已就绪，请手动发送", restored);
        try
        {
            if (!check.SendButton.TryGetCurrentPattern(InvokePattern.Pattern, out var pattern)
                || !check.SendButton.Current.IsEnabled || !safe() || !original.Window.IsCurrent)
                return new(DeliveryStatus.Attached, "附件已就绪，请手动发送", restored);
            ((InvokePattern)pattern).Invoke();
            for (int i = 0; i < 12 && safe(); i++)
            {
                await Task.Delay(150, cancellation);
                var after = await Observe(original, name);
                if (after is { RemoveFound: false, NameFound: false, Busy: false, Failed: false, Focus.Empty: true })
                    return new(DeliveryStatus.Submitted, "已提交", restored);
            }
        }
        catch (Exception ex) when (ex is InvalidOperationException or ElementNotAvailableException or System.Runtime.InteropServices.COMException)
        {
            Trace.TraceWarning("无法核实提交状态：{0}", ex.Message);
        }
        return new(DeliveryStatus.SubmitRequested, "提交状态未知，请检查对话", restored);
    }
}
