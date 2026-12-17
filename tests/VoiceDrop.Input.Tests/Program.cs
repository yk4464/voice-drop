using VoiceDrop.Input;
using static VoiceDrop.Input.Modifiers;

int checks = 0;

void Check(bool condition, string scenario)
{
    if (!condition) throw new InvalidOperationException(scenario);
    checks++;
}

HotkeyState State(int key, Modifiers modifiers = None)
{
    var state = new HotkeyState(() => 42);
    state.Configure(new(key, modifiers), window => window == 42, _ => false);
    return state;
}

void Step(HotkeyState state, int key, bool down, bool suppress = false, Signal signal = Signal.None,
    [System.Runtime.CompilerServices.CallerLineNumber] int line = 0)
{
    var expected = new Decision(suppress, signal, signal == Signal.Pressed ? 42 : 0);
    Check(state.Handle(new(key, down)) == expected, $"状态转换不符，测试第 {line} 行。");
}

foreach (int key in new[] { 0x20, 0x41, 0x30, 0x60, 0xBA, 0x0D, 0x08 })
{
    var shortcut = new Shortcut(key, None);
    Check(shortcut.Validate() is null && shortcut.AffectsTyping, "普通输入键可单独绑定并显示提示");
}
Check(new Shortcut(0x41, Shift).AffectsTyping, "大写字母影响输入");
Check(!new Shortcut(0x41, Alt | Shift).AffectsTyping, "修饰组合无需打字提示");
Check(new Shortcut(0x5D, None) is { DisplayName: "菜单键", AffectsTyping: false } menu
    && menu.Validate() is null, "菜单键可独立绑定");
Check(new Shortcut(0x7C, None) is { DisplayName: "F13" } function
    && function.Validate() is null, "扩展功能键可用");
Check(new Shortcut(0x20, Control | Shift).DisplayName == "Ctrl + Shift + 空格", "组合显示顺序");
foreach (var invalid in new Shortcut[]
{
    new(-1, None), new(0, None), new(1, None), new(4, None), new(7, None), new(255, None),
    new(256, None), new(0xE7, None), new(0xE5, None), new(0x11, None), new(0xA5, Alt),
    new(0x41, (Modifiers)16), new(0x1B, None), new(0x1B, Control | Shift),
    new(0x56, Control), new(0x4C, Win), new(9, Alt), new(9, Alt | Shift), new(0x2E, Control | Alt)
})
    Check(invalid.Validate() is not null, "拒绝保留或无效的按键组合");

Check(KeyTransition.Keyboard(0x100, 0x10, 0x2A, 0) == new KeyTransition(0xA0, true), "左 Shift");
Check(KeyTransition.Keyboard(0x101, 0x10, 0x36, 0x80) == new KeyTransition(0xA1, false), "右 Shift");
Check(KeyTransition.Keyboard(0x100, 0x11, 0x1D, 1) == new KeyTransition(0xA3, true), "右 Ctrl");
Check(KeyTransition.Keyboard(0x104, 0x12, 0x38, 0) == new KeyTransition(0xA4, true), "左 Alt");
Check(KeyTransition.Keyboard(0x105, 0x12, 0x38, 0xA1) == new KeyTransition(0xA5, false), "右 Alt");
Check(KeyTransition.Keyboard(0x100, 0xA5, 0, 0) == new KeyTransition(0xA5, true), "保留上报侧别");
Check(KeyTransition.Keyboard(0x100, 0x41, 0, 0x10) is null
    && KeyTransition.Keyboard(0x101, 0x41, 0, 2) is null, "排除注入键盘事件");
Check(KeyTransition.Keyboard(0x100, 5, 0, 0) is null
    && KeyTransition.Keyboard(0x100, 255, 0, 0) is null, "键盘不冒充侧键或硬件 Fn");
Check(KeyTransition.Mouse(0x20B, 1 << 16, 0) == new KeyTransition(5, true), "侧键一按下");
Check(KeyTransition.Mouse(0x20C, 2 << 16, 0) == new KeyTransition(6, false), "侧键二抬起");
Check(KeyTransition.Mouse(0x20B, 1 << 16, 1) is null && KeyTransition.Mouse(0x20C, 2 << 16, 2) is null
    && KeyTransition.Mouse(0x200, 1 << 16, 0) is null && KeyTransition.Mouse(0x20B, 3 << 16, 0) is null,
    "排除注入鼠标事件、移动和无效侧键");

foreach (var (left, right) in new[] { (0xA0, 0xA1), (0xA2, 0xA3), (0xA4, 0xA5), (0x5B, 0x5C), (5, 6) })
{
    var first = new Shortcut(left, None);
    var second = new Shortcut(right, None);
    Check(first.Validate() is null && second.Validate() is null && first.DisplayName != second.DisplayName,
        "成对按键可分别绑定且可区分");
    foreach (var (selected, other) in new[] { (left, right), (right, left) })
    {
        var single = State(selected);
        Step(single, other, true);
        Step(single, other, false);
        Step(single, selected, true, true, Signal.Pressed);
        Step(single, selected, true, true);
        Step(single, 0x41, true);
        Step(single, 0x41, false);
        Step(single, selected, false, true, Signal.Released);
        Step(single, selected, false);
        Check(!single.NeedsRecovery, "完整抬起后不保留超时任务");
    }
}

// Ctrl 与 Shift 可以来自任一侧。枚举三键的全部松开顺序。
foreach (int control in new[] { 0xA2, 0xA3 })
foreach (int shift in new[] { 0xA0, 0xA1 })
foreach (int main in new[] { 0x4B, 5 })
foreach (int[] order in new[]
{
    new[] { control, shift, main }, new[] { control, main, shift },
    new[] { shift, control, main }, new[] { shift, main, control },
    new[] { main, control, shift }, new[] { main, shift, control }
})
{
    var chord = State(main, Control | Shift);
    Step(chord, control, true);
    Step(chord, shift, true);
    Step(chord, main, true, true, Signal.Pressed);
    Step(chord, main, true, true);
    Step(chord, order[0], false, order[0] == main, Signal.Released);
    Step(chord, order[1], false, order[1] == main);
    Step(chord, order[2], false, order[2] == main);
    Check(!chord.NeedsRecovery, "各种松开顺序均只产生一次释放");
}

var toggle = State(0x4B, Control);
Step(toggle, 0xA2, true);
Step(toggle, 0x4B, true, true, Signal.Pressed);
Step(toggle, 0x4B, false, true, Signal.Released);
Step(toggle, 0x4B, true);
Step(toggle, 0x4B, false);
Step(toggle, 0xA2, false);
Step(toggle, 0xA3, true);
Step(toggle, 0x4B, true, true, Signal.Pressed);
Step(toggle, 0xA3, false, false, Signal.Released);
Step(toggle, 0xA3, true);
Step(toggle, 0x4B, true, true);
Step(toggle, 0x4B, false, true);
Step(toggle, 0x4B, true);
Step(toggle, 0x4B, false);
Step(toggle, 0xA3, false);
Check(!toggle.NeedsRecovery, "未完整松开前不允许再次切换");

int windows = 0, scopes = 0;
bool allowed = false;
var scoped = new HotkeyState(() => { windows++; return 42; });
scoped.Configure(new(0x20, Alt), w => { scopes++; return allowed && w == 42; }, _ => false);
Step(scoped, 0x41, true);
Step(scoped, 0x41, false);
Step(scoped, 0x20, true);
Step(scoped, 0xA5, true);
Step(scoped, 0x20, true);
Step(scoped, 0x20, false);
Step(scoped, 0xA2, true);
Step(scoped, 0x20, true);
Step(scoped, 0x20, false);
Step(scoped, 0xA2, false);
Check(windows == 0 && scopes == 0, "非精确匹配不读取前台窗口");
Step(scoped, 0x20, true);
allowed = true;
Step(scoped, 0x20, true);
Step(scoped, 0x20, false);
Step(scoped, 0x20, true, true, Signal.Pressed);
allowed = false;
scoped.Enabled = false;
Step(scoped, 0x20, true, true);
Step(scoped, 0x20, false, true, Signal.Released);
Step(scoped, 0xA5, false);
Step(scoped, 0xA4, true);
Step(scoped, 0x20, true);
scoped.Enabled = true;
Step(scoped, 0x20, true);
Step(scoped, 0x20, false);
Step(scoped, 0xA4, false);
Check(windows == 2 && scopes == 2, "禁用、重复按下和抬起均不重复查询范围");

var missing = new HotkeyState(() => 0);
missing.Configure(new(0x5D, None), _ => throw new InvalidOperationException("无前台窗口时不能调用范围判断"), _ => false);
Step(missing, 0x5D, true);
Step(missing, 0x5D, false);

var cancel = State(0xA5);
Step(cancel, 0x1B, true);
cancel.ListenForEscape = true;
Step(cancel, 0x1B, true);
Step(cancel, 0x1B, false);
Step(cancel, 0xA5, true, true, Signal.Pressed);
Step(cancel, 0x1B, true, true, Signal.Cancelled);
cancel.ListenForEscape = false;
Step(cancel, 0x1B, true, true);
Step(cancel, 0x1B, false, true);
Step(cancel, 0xA5, false, true);
Step(cancel, 0x1B, true);
Step(cancel, 0x1B, false);
cancel.ListenForEscape = true;
Step(cancel, 0x1B, true, true, Signal.Cancelled);
Step(cancel, 0x1B, false, true);

var recovery = State(5);
Step(recovery, 5, true, true, Signal.Pressed);
Check(recovery.Reset() == new Decision(false, Signal.Cancelled) && !recovery.NeedsRecovery,
    "休眠或抬起丢失时取消，无残余按下状态");
Step(recovery, 5, false);
Step(recovery, 5, true, true, Signal.Pressed);
Check(recovery.Configure(new(0x5D, None), _ => true, k => k == 0x5D).Signal == Signal.Cancelled
    && recovery.NeedsMouse, "重新配置时保留旧侧键配对");
Step(recovery, 5, false, true);
Check(!recovery.NeedsMouse, "旧侧键释放后无需鼠标钩子");
Step(recovery, 0x5D, true);
Step(recovery, 0x5D, false);
Step(recovery, 0x5D, true, true, Signal.Pressed);
Step(recovery, 0x5D, false, true, Signal.Released);
Check(recovery.Reset() == default, "空闲恢复不发送取消事件");

var staleModifier = State(0x41, Control);
Step(staleModifier, 0xA2, true);
Check(staleModifier.NeedsRecovery && staleModifier.Reset() == default,
    "单独的修饰键丢失抬起事件时清空键态，不发送取消");
Step(staleModifier, 0x41, true);
Step(staleModifier, 0x41, false);
Step(staleModifier, 0xA2, true);
Step(staleModifier, 0x41, true, true, Signal.Pressed);
Step(staleModifier, 0xA3, true);
Step(staleModifier, 0xA3, false);
Step(staleModifier, 0xA2, false, false, Signal.Released);
Step(staleModifier, 0x41, false, true);
Check(!staleModifier.NeedsRecovery, "按下后临时添加同类修饰键不改变起始侧别");

Console.WriteLine($"通过 {checks} 项确定性检查。");
