using System.Runtime.InteropServices;
using System.Windows.Automation;
using System.Windows.Automation.Text;
using System.Diagnostics;

namespace VoiceDrop.Delivery;

public sealed record ComposerFocus(WindowTarget Window, string EditorId, string BodyId, bool Empty, bool HasSelection)
{
    public bool Recovered { get; init; }
    public bool Matches(ComposerFocus? other) => other != null && Window == other.Window
        && EditorId == other.EditorId && BodyId == other.BodyId;
}

internal sealed record Observation(ComposerFocus Focus, bool NameFound, bool RemoveFound,
    bool Busy, bool Failed, bool OtherAttachments, AutomationElement? SendButton, AutomationElement? RemoveButton)
{
    public bool Confirmed => NameFound && RemoveFound && !Busy && !Failed;
}

public static class CodexComposer
{
    private static string Id(AutomationElement e) => string.Join(".", e.GetRuntimeId());

    public static ComposerFocus? Capture(WindowTarget window) => Read(window, null)?.Focus;

    internal static Observation? Read(WindowTarget window, string? fileName)
    {
        if (!window.IsCurrent || !window.IsCodex) return null;
        var first = ReadOnce(window, fileName, out bool retry);
        if (!retry) return first;

        // Chromium 刷新控件树时，旧节点可能在枚举中途失效。只重读一次，不重试粘贴或发送。
        Thread.Sleep(60);
        if (!window.IsCurrent) return null;
        var second = ReadOnce(window, fileName, out _);
        return second == null ? null : second with { Focus = second.Focus with { Recovered = true } };
    }

    private static Observation? ReadOnce(WindowTarget window, string? fileName, out bool retry)
    {
        retry = false;
        try
        {
            var editor = AutomationElement.FocusedElement;
            if (editor is null) { retry = true; return null; }
            var e = editor.Current;
            if (e.ProcessId != window.ProcessId || e.ControlType != ControlType.Edit || !e.HasKeyboardFocus
                || e.IsPassword || !e.IsEnabled || e.IsOffscreen || e.FrameworkId != "Chrome"
                || !e.ClassName.Split(' ').Contains("ProseMirror")) return null;
            var walker = TreeWalker.RawViewWalker;
            var body = walker.GetParent(editor);
            if (body == null) { retry = true; return null; }
            if (!body.Current.ClassName.Contains("ComposerLayoutBody-", StringComparison.Ordinal)) return null;
            if (!editor.TryGetCurrentPattern(ValuePattern.Pattern, out var value) ||
                value is not ValuePattern v || v.Current.IsReadOnly) return null;
            bool empty = string.IsNullOrWhiteSpace(v.Current.Value);
            bool selected = true;
            if (editor.TryGetCurrentPattern(TextPattern.Pattern, out var text) && text is TextPattern pattern
                && pattern.SupportedTextSelection != SupportedTextSelection.None)
            {
                var ranges = pattern.GetSelection();
                selected = ranges.Any(r => r.CompareEndpoints(TextPatternRangeEndpoint.Start, r, TextPatternRangeEndpoint.End) != 0);
            }

            var focus = new ComposerFocus(window, Id(editor), Id(body), empty, selected);
            bool nameFound = false, removeFound = false, busy = false, failed = false, other = false;
            AutomationElement? send = null, remove = null;
            int sendCount = 0;
            foreach (AutomationElement control in body.FindAll(TreeScope.Descendants, Condition.TrueCondition))
            {
                var info = control.Current;
                var type = info.ControlType;
                if (type == ControlType.ProgressBar) busy = true;
                if (type == ControlType.Edit) continue;
                if (info.ClassName.Contains("composer-attachment", StringComparison.OrdinalIgnoreCase) && fileName == null)
                    other = true;
                if (type != ControlType.Button && type != ControlType.Text && type != ControlType.Group) continue;
                var name = info.Name.Trim();
                if (name.Length == 0) continue;
                if (fileName != null && name.Equals(fileName, StringComparison.OrdinalIgnoreCase)) nameFound = true;
                if (name.StartsWith("Uploading ", StringComparison.OrdinalIgnoreCase)
                    || name.StartsWith("正在上传", StringComparison.Ordinal) || name.StartsWith("上传中", StringComparison.Ordinal))
                    busy = true;
                if (name is "Retry upload" or "重试上传" or "重新上传" or "上传失败" or "Unable to upload file") failed = true;
                if (type != ControlType.Button) continue;
                if (IsRemove(name, fileName))
                {
                    remove = control;
                    removeFound = true;
                }
                else if (name.StartsWith("移除", StringComparison.Ordinal) || name.StartsWith("删除", StringComparison.Ordinal)
                    || name.StartsWith("Remove ", StringComparison.OrdinalIgnoreCase)) other = true;

                if (name is "发送" or "发送消息" or "发送提示" or "Send" or "Send message" or "Send prompt"
                    && info.IsEnabled && !info.IsOffscreen && control.TryGetCurrentPattern(InvokePattern.Pattern, out _))
                {
                    send = control;
                    sendCount++;
                }
            }
            if (!window.IsCurrent || !editor.Current.HasKeyboardFocus) return null;
            return new Observation(focus with { Empty = empty && !other }, nameFound, removeFound, busy, failed, other,
                sendCount == 1 ? send : null, remove);
        }
        catch (Exception ex) when (ex is ElementNotAvailableException or InvalidOperationException or COMException
            or System.ComponentModel.Win32Exception or UnauthorizedAccessException or NotSupportedException)
        {
            Debug.WriteLine(ex.Message);
            retry = ex is ElementNotAvailableException or InvalidOperationException or COMException;
            return null;
        }
    }

    private static bool IsRemove(string label, string? fileName)
    {
        if (fileName == null) return false;
        foreach (var prefix in new[] { "Remove ", "移除", "删除" })
            if (label.StartsWith(prefix, StringComparison.OrdinalIgnoreCase)
                && label[prefix.Length..].Trim(' ', '“', '”', '"', '「', '」').Equals(fileName, StringComparison.OrdinalIgnoreCase))
                return true;
        return false;
    }
}
