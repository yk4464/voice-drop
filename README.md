# VoiceDrop

在 Windows 上按住快捷键说话，松开后得到一段可以粘贴的录音。在 Codex 桌面端的对话输入框里，VoiceDrop 会尝试直接附加录音。其他应用里，按 `Ctrl + V` 就能粘贴录音文件。

<p align="center">
  <img src="assets/recording.png" width="334" alt="鼠标靠近录音条后，左侧可取消，右侧可完成录音">
</p>

## 开始使用

1. 在 Windows 10 或 11 x64 上解压 `VoiceDrop-win-x64.zip`，双击 `VoiceDrop.exe`。无需安装 .NET、FFmpeg 或额外的 Opus 运行库。
2. 选好麦克风和快捷键，点击「保存设置」。默认使用键盘上的菜单键。没有这个键时，点快捷键右侧的铅笔，按下想用的组合键或鼠标侧键。
3. 把光标放进目标输入框，按住快捷键说话，松开结束。也可以选择「单击切换」，按一次开始，再按一次结束。
4. 录音时按 `Esc` 取消。鼠标靠近录音条后，左侧的 × 取消，右侧的 ✓ 完成。按键不足 350 毫秒或实际音频不足 300 毫秒时会忽略这次录音。

关闭设置窗口后程序继续在托盘运行。左击托盘图标打开设置，右击可暂停快捷键、复制上条录音或退出。启动参数 `--background` 可直接进入托盘。

![VoiceDrop 的录音设置，示例选中 Opus 格式](assets/settings.png)

## 附件和发送

- **默认只附加。** 在录音前点进 Codex 输入框。切换过窗口、选中了文字，或无法确认原输入框时，VoiceDrop 会改为复制文件，方便手动粘贴。
- **自动发送默认关闭。** 在「发送与存储」中打开后，只有原草稿为空、没有其他附件、录音已上传且能确认唯一发送按钮时才会尝试发送。状态不明时请先检查草稿，避免重复发送。
- **指定应用。** 如果快捷键影响日常输入，可以把生效范围设为「指定应用」，填写 `Codex, notepad.exe` 这样的列表。应用之间用逗号分隔。
- **复制的是文件。** 目标应用需要支持粘贴文件。确认附件就绪后，VoiceDrop 会尝试还原先前的剪贴板内容。如果你已复制了其他内容，它会保留新内容。

录音和编码都在本机完成。VoiceDrop 不做语音转文字。附加到 Codex 时，Codex 可能在发送消息前就开始上传文件。

## 格式与历史

所有录音均为 48 kHz 单声道。实际文件大小随音频内容、时长和容器开销变化。

| 设置 | 文件 | 每分钟约占 | 适合 |
| --- | --- | ---: | --- |
| M4A（默认） | `.m4a`，AAC 96 kbps | 720 KB | 日常使用 |
| Opus | `.ogg`，24 kbps 可变码率 | 180 KB | 长语音、小附件 |
| MP3 | `.mp3`，128 kbps | 960 KB | 需要 MP3 的应用 |
| WAV | `.wav`，16 位 PCM | 5.8 MB | 保留未压缩音频 |

「最近录音」最多显示 80 条，待重试的排在前面。编码或投递失败时，可在这里重试复制。重试不会自动发送。默认保留 7 天，可选「不自动清理」。自动清理会跳过待重试、已修改和剪贴板仍在使用的录音。

录音时程序意外退出，重启后可在「最近录音」点「重试复制」。VoiceDrop 会尝试恢复已写入文件的尾音，还没登记格式的录音按 WAV 保存。如果提示保存目录里有同名文件，请先移走提示中的文件，再重试。原始录音会保留到成品和索引都保存成功。

配置和历史沿用旧版目录 `%LOCALAPPDATA%\VoiceDrop\`，其中 `settings.json` 保存设置，`recordings.json` 保存录音索引，`Recordings\` 是默认保存目录，`Pending\` 保存待处理的原始音频。

**从旧版切换时**，先在托盘退出旧版，再启动新版。两版共用单实例锁和数据目录。如果更换了程序路径，请在新版设置中重新确认开机自启。

## 从源码构建

需要 Windows x64、Rust stable 的 `x86_64-pc-windows-msvc` 工具链、Visual Studio 2022 C++ 桌面开发工具、Windows SDK 和 CMake。CMake 用于编译静态链接的 libopus。

在仓库根目录运行 PowerShell 脚本。它会查找 Visual Studio 随附的 CMake，生成 `artifacts\win-x64\VoiceDrop.exe` 和 `artifacts\VoiceDrop-win-x64.zip`。

```powershell
.\publish.ps1
```

直接使用 Cargo 时，请先确保 `cmake.exe` 在当前终端的 `PATH` 中。以下命令分别用于运行、测试和静态检查。

```powershell
cargo run --locked --bin VoiceDrop
cargo test --locked --all-targets
cargo clippy --locked --all-targets -- -D warnings
cargo fmt --all --check
```

测试用合成音频检查编码质量，枚举输入设备但不录音。设置页和录音条可用离屏渲染检查，具体命令见 [AGENTS.md](AGENTS.md)。

## 许可

VoiceDrop 使用 [MIT 许可证](LICENSE)。随程序分发的音频组件保留各自的[第三方许可声明](src/audio/ThirdPartyNotices.txt)。
