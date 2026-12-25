# LocalDictation · Windows 离线听写

按住听写键，在当前文本框说话，松开定稿。Rust 桌面版在本机 CPU 上运行中英流式识别，可选择个人词库、数字格式和自动停录。

**[下载 Windows x64 Beta](https://github.com/armyja/LocalDictation/releases/tag/v0.1.0-beta.1)** · [功能总览](docs/rust-features.md) · [配置参考](docs/rust-configuration.md) · [技术架构](docs/rust-architecture.md) · [问题反馈](https://github.com/armyja/LocalDictation/issues) · [开发清单](docs/windows-settings-tasklist.md)

**English** · Offline Chinese and English dictation for Windows x64. Download the portable ZIP from the pre-release, extract it fully, quit any older copy and run `ld-windows.exe`. Hold mouse button 5 while speaking. Open `ld-settings.exe` to change the shortcut. The ZIP includes CPU models. No Python or cloud account is needed for dictation.

## 你可以这样用

- **日常输入**　按住听写或按次录音。可以边说边看预览，也可以只在结束时写入定稿。
- **专名和常用话术**　选中改对的词，用快捷键加入个人词库。需要重复输入整段内容时，用独立的语音模板键。
- **数字和缩写**　可选择保留汉字、转换数字与百分比，或同时转换算式。英文缩写可按词表拼接。
- **接入其他程序**　可单独开启本机回环语音服务。它与桌面听写使用独立的识别器，不调用桌面润色。

## 第一次使用

1. 下载附件 `LocalDictation-v0.1.0-beta.1-windows-x64.zip` 和同名 `.sha256`。用 PowerShell 的 `Get-FileHash 文件名.zip -Algorithm SHA256` 对照校验值。GitHub 自动生成的 Source code 压缩包只含源码。
2. 完整解压到新目录，保留 DLL 和 `models`。退出旧版本，再双击 **ld-windows.exe**。它会在系统托盘常驻。只打开设置不会启动听写。
3. 在记事本空白页按住 **鼠标侧键 5** 试说一句。没有侧键时打开 **ld-settings.exe → 听写键 → 按键识别**，按下并松开 F1–F12、右 Ctrl 或侧键，保存。已有配置沿用原键。
4. 若系统缺少 `VCRUNTIME140.dll`，请从[微软](https://aka.ms/vc14/vc_redist.x64.exe)获取 x64 运行库。Beta 尚未签名，遇到安全提示请核对来源、校验值和系统检测结果，保留系统防护。

### 试试按一次开始听写

打开「听写键」，选择「按一次开始，再按一次定稿」。想让它在停顿后自动结束，再勾选「静音后自动结束」。下图取自 Rust 源码版的设置窗口，最后一帧是重新打开设置后的状态。已发布的 Beta.1 界面可能不同。

![从按住说话切换为按次听写，再开启静音自动结束](site/static/images/recording-mode.gif)

### 常用操作

| 想做什么 | 在哪里设置 |
| --- | --- |
| 不想一直按住 | 在「听写键」选择按一次开始、再按一次结束。长篇听写按停顿分段，手动结束 |
| 静音后自动结束 | 非长篇的按次模式才可开启。Beta.1 预设 1.2 秒，容易截断思考停顿。可手动设为 3 秒。新版源码只对未指定时长的配置预设 3 秒，自动结束仍默认关闭 |
| 快速加词 | 开启「个人词库」中的选词快捷键。选中一个词，Ctrl+Alt+F7 保存，Ctrl+Alt+F6 临时使用，下一句生效 |
| 输入百分比和算式 | 「听写键 → 文字格式」可选保留原文、转换数字和百分比，或同时转换算式 |
| 少量改口或停顿 | 「通用」中可单独开启[实验性改口整理与停顿试算](docs/windows-speech-repair.md)。请核对人名、金额、日期和否定词 |

主分支 `main` 维护 Rust 版，包含 Beta.1 之后的改动。已发布版设置从「个人词库」开始，服务器设置在「听写键」底部。源码版从「概览」开始。选词快捷键在「个人词库 → 学习与快捷键」，服务器设置在「本机服务」。「概览」优先显示当前生效的听写键，若与保存值不同会单独提示。听写空闲时可用托盘菜单切换录音方式。「关于」页和托盘菜单都能打开数据目录。

## 数据与升级

见[应用兼容性、数据存放与随包许可](docs/windows-compatibility.md)。在新应用试用前，先用空白文档确认上屏、取消和换框行为。

- 默认数据目录为 `%LOCALAPPDATA%\LocalDictation`，可由 `LD_SETTINGS_DIR` 或指定的设置路径改变。配置、快捷键、模板等在 `settings.toml`，词库、规则和学习证据在同目录的 `settings.lexicon.sqlite3` 及可能存在的 SQLite 辅助文件中。词库导出文件也可能含个人文本。
- 升级前退出常驻程序和设置窗口，备份**整个数据目录**并保留旧程序。解压到不同位置仍可能共用数据。回退时退出新版，另存新数据后恢复旧程序与对应备份。导入默认合并，勾选替换会清空原词库。
- 个人学习、上下文热词和选词快捷键可分别关闭。启用学习时会在本机记录符合条件的修改，启动时可能清理过期自动词、降级旧自动规则。关闭学习不会自动删除既有记录。
- 基础听写无需联网。开启本地 LLM 润色会把桌面定稿发送给本机 Ollama。WebSocket 服务默认关闭，只监听回环，跳过桌面改口与 LLM。跨机使用见 [SSH 隧道说明](docs/rust-asr-tunnel.md)。
- 只有调试构建显式指定 `LD_CAPTURE_WAV` 才启用该会话录音保存入口。可选的 `save_eval_cases` 会把符合条件的修改词对写入 `eval_cases.jsonl`。调试日志、诊断输出、备份和截图可能含路径或文本，提交问题前请脱敏。

## 开发与许可

Rust 工作区包含 `ld-core`、`ld-asr-sherpa`、`ld-windows`、`ld-settings` 和 `ld-replay`。在 Windows x64 MSVC 环境安装 Rust 及 C++ 构建工具。构建语音程序需要匹配的 sherpa-onnx 导入库和 DLL，回放另需本地 X-ASR 模型。源码归档不含模型。

```powershell
cargo test --locked -p ld-settings -p ld-core
cargo build --release --locked -p ld-windows -p ld-settings -p ld-replay
```

详见[识别回放与测量](docs/rust-dictation-benchmarks.md)和 [Windows 构建与 Beta 包校验](docs/rust-windows-packaging.md)。[历史 Python / Go 文档](legacy/README.md)仅适用于旧版。

Rust 工作区的自有代码采用 [MIT](LICENSE) 许可。X-ASR、Silero VAD、sherpa-onnx、ONNX Runtime 与其他第三方组件保留各自许可，详见发布包中的 `licenses/` 和 [X-ASR 许可](packaging/windows/licenses/X-ASR.txt)。
