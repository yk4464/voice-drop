using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Windows.Automation;
using VoiceDrop.Delivery;

namespace VoiceDrop.Probe;

internal static class Program
{
    [MTAThread]
    private static int Main(string[] args)
    {
        Console.OutputEncoding = System.Text.Encoding.UTF8;
        if (args is ["check", var test] && Path.GetFileName(test).StartsWith("VoiceDrop-Test-", StringComparison.Ordinal))
        {
            var counts = Windows().Select(w => CountCopies(w, Path.GetFileName(test))).ToArray();
            return counts.Contains(0) && counts.All(c => c <= 0) ? 0 : 6;
        }
        if (args is ["paste", var file]) return Paste(Path.GetFullPath(file));
        if (args is ["clipboard", var audio])
        {
            using var copy = FileClipboard.Copy(audio, true, FileClipboard.Sequence, true);
            var matches = copy.IsCurrent && FileClipboard.Contains(audio);
            var restored = copy.Restore();
            Console.WriteLine($"CF_HDROP 与磁盘文件一致={matches}，还原剪贴板={restored}");
            return matches && restored ? 0 : 1;
        }
        if (args is not ["inspect"])
        {
            Console.Error.WriteLine("用法：VoiceDrop.Probe inspect | clipboard <录音路径> | paste <测试音频路径> | check <测试音频路径>");
            return 2;
        }

        var windows = Windows();
        Console.WriteLine($"Codex 窗口 {windows.Length}");
        foreach (var window in windows)
        {
            Console.WriteLine($"应用 {window.Executable} / {window.Family}，前台={window.IsCurrent}");
            var root = AutomationElement.FromHandle(window.Handle);
            var watch = Stopwatch.StartNew();
            var editors = root.FindAll(TreeScope.Descendants, new PropertyCondition(
                AutomationElement.ControlTypeProperty, ControlType.Edit));
            Console.WriteLine($"编辑框 {editors.Count}，读取耗时 {watch.ElapsedMilliseconds} ms");
            foreach (AutomationElement edit in editors.Cast<AutomationElement>().Take(8))
            {
                Describe(edit);
                if (edit.Current.IsOffscreen) continue;
                var parent = edit;
                for (int depth = 1; depth <= 7; depth++)
                {
                    parent = TreeWalker.RawViewWalker.GetParent(parent);
                    if (parent == null || parent.Current.ControlType == ControlType.Document) break;
                    Console.Write($"  {depth}  ");
                    Describe(parent);
                    if (depth == 1) InspectControls(parent);
                    if (parent.Current.BoundingRectangle.Height > 500) break;
                }
            }
            if (window.IsCurrent && AutomationElement.FocusedElement is { } focused)
            {
                Console.Write("键盘焦点 ");
                Describe(focused);
            }
        }
        return windows.Length > 0 ? 0 : 1;
    }

    private delegate bool EnumerateWindow(nint hwnd, nint data);
    [DllImport("user32.dll")] private static extern bool EnumWindows(EnumerateWindow callback, nint data);
    [DllImport("user32.dll")] private static extern bool IsWindowVisible(nint hwnd);
    [DllImport("user32.dll")] private static extern uint GetWindowThreadProcessId(nint hwnd, out int pid);

    private static WindowTarget[] Windows()
    {
        var ids = Process.GetProcessesByName("ChatGPT").Concat(Process.GetProcessesByName("Codex"))
            .Select(x => x.Id).ToHashSet();
        var results = new List<WindowTarget>();
        EnumWindows((h, _) =>
        {
            GetWindowThreadProcessId(h, out int process);
            if (!ids.Contains(process) || !IsWindowVisible(h)) return true;
            var window = WindowTarget.Read(h);
            if (window.IsCodex) results.Add(window);
            return true;
        }, 0);
        return results.ToArray();
    }

    private static int CountCopies(WindowTarget window, string name)
    {
        var root = AutomationElement.FromHandle(window.Handle);
        var editors = root.FindAll(TreeScope.Descendants,
            new PropertyCondition(AutomationElement.ControlTypeProperty, ControlType.Edit));
        int bodies = 0, files = 0;
        foreach (AutomationElement editor in editors)
        {
            var pane = TreeWalker.RawViewWalker.GetParent(editor);
            if (pane == null || !pane.Current.ClassName.Contains("ComposerLayoutBody-")) continue;
            bodies++;
            foreach (AutomationElement item in pane.FindAll(TreeScope.Descendants, Condition.TrueCondition))
                if (item.Current.ControlType != ControlType.Edit && item.Current.Name.Contains(name, StringComparison.OrdinalIgnoreCase))
                    files++;
        }
        Console.WriteLine($"可检查的对话框={bodies}，匹配测试文件的控件={files}");
        return bodies > 0 ? files : -1;
    }

    private static int Paste(string file)
    {
        string name = Path.GetFileName(file);
        if (!name.StartsWith("VoiceDrop-Test-", StringComparison.Ordinal) || !File.Exists(file))
            throw new ArgumentException("仅接受 VoiceDrop-Test- 开头的合成测试文件。");
        var watch = Stopwatch.StartNew();
        Console.WriteLine("等待 Codex 空白编辑框，不会发送。");
        while (watch.Elapsed < TimeSpan.FromMinutes(4))
        {
            Thread.Sleep(300);
            var target = WindowTarget.Read(WindowTarget.Foreground);
            if (!target.IsCodex) continue;
            var focus = AttachmentDelivery.CaptureAsync(target).GetAwaiter().GetResult();
            if (focus is not { Empty: true, HasSelection: false }) continue;
            Thread.Sleep(500);
            var result = AttachmentDelivery.DeliverAsync(file, focus, false, probe: true).GetAwaiter().GetResult();
            Console.WriteLine($"测试结果={result.Status}，{result.Message}，已还原={result.ClipboardRestored}");
            if (!target.IsCurrent || result.Status == DeliveryStatus.Failed) return 3;
            var state = CodexComposer.Read(target, name);
            Console.WriteLine($"名称={state?.NameFound}，移除按钮={state?.RemoveFound}，忙碌={state?.Busy}，可发送={state?.SendButton != null}");
            if (state?.RemoveButton != null && state.Confirmed && focus.Matches(state.Focus) && target.IsCurrent)
            {
                if (state.RemoveButton.TryGetCurrentPattern(InvokePattern.Pattern, out var pattern))
                {
                    Thread.Sleep(750);
                    var check = CodexComposer.Read(target, name);
                    if (check?.RemoveButton != null && focus.Matches(check.Focus) && check.Confirmed && target.IsCurrent)
                    {
                        ((InvokePattern)pattern).Invoke();
                        Thread.Sleep(500);
                        if (CountCopies(target, name) != 0) return 6;
                        Console.WriteLine("当前对话框已无测试附件。");
                    }
                }
            }
            else if (target.IsCurrent)
            {
                var active = AutomationElement.FocusedElement;
                if (active != null && active.Current.ClassName.Split(' ').Contains("ProseMirror"))
                {
                    var body = TreeWalker.RawViewWalker.GetParent(active);
                    if (body != null) InspectControls(body);
                }
            }
            return result.Status == DeliveryStatus.Attached ? 0 : 4;
        }
        Console.WriteLine("未等到空白且有焦点的 Codex 输入框，没有执行粘贴。");
        return 5;
    }

    private static void InspectControls(AutomationElement pane)
    {
        foreach (AutomationElement c in pane.FindAll(TreeScope.Descendants, Condition.TrueCondition))
        {
            var info = c.Current;
            if (info.ControlType == ControlType.Text || info.ControlType == ControlType.Edit) continue;
            var label = info.ControlType == ControlType.Button ? info.Name : "";
            if (!System.Text.RegularExpressions.Regex.IsMatch(label, "^(发送|添加|附加|听写|切换|停止|语音|开始|提交|取消|模型|正在|Send|Stop|Add|Attach|Dictate|Submit|Queue|Steer|排队|引导|跟进|移除|删除|Remove|录制|更多|[+]$)") || label.Length > 36) label = "";
            Console.WriteLine($"    {info.ControlType.ProgrammaticName} {info.ClassName[..Math.Min(50,info.ClassName.Length)]} {info.IsEnabled} {info.IsOffscreen} {label}");
        }
    }

    private static void Describe(AutomationElement element)
    {
        var c = element.Current;
        var rect = c.BoundingRectangle;
        Console.WriteLine($"{c.ControlType.ProgrammaticName} class={c.ClassName[..Math.Min(160,c.ClassName.Length)]} "
            + $"id={c.AutomationId[..Math.Min(60,c.AutomationId.Length)]} focus={c.HasKeyboardFocus} enabled={c.IsEnabled} "
            + $"framework={c.FrameworkId} bounds={rect} patterns={string.Join(',',element.GetSupportedPatterns().Select(x=>x.ProgrammaticName))}");
    }
}
