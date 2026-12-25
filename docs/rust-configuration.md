# 配置、快捷键与命令行参考

常用设置可在托盘中选择「设置」修改。第一次使用请先看[安装与听写](../README.md)。以下内容对应当前 Rust 源码，已发布的 Beta.1 缺少部分新选项。

## 按需求选开关

- **不想一直按着说话**。在「听写键 → 录音方式」选「按一次开始，再按一次定稿」。按一下开始说话，再按一下，确认只写入一次。
- **说完后自动结束**。用按次模式，关闭长篇听写，勾选「静音后自动结束」。先把等待时间设为 3 秒，试说一句，观察停顿后录音图标是否消失。
- **只转数字，不转算式**。在「听写键 → 文字格式」选「数字和百分比」（`number_style = "arabic"`）。说「百分之七十六」，核对结果是不是 `76%`。
- **临时记住项目名**。在「个人词库 → 学习与快捷键」开启选词快捷键。选中短词按 `Ctrl+Alt+F6`，下一句在同一应用试说。
- **展开常用模板**。在「语音模板」里设置独立模板键，保存口令和内容。在空白文档中按住模板键说口令，松开后核对展开的内容。

## 数据目录与文件

默认目录为 `%LOCALAPPDATA%\LocalDictation`。可用 `LD_SETTINGS_DIR` 为同一组程序指定数据目录。`ld-settings.exe --settings PATH` 只指定本次设置窗口编辑的文件，已经运行的听写程序不会自动切换到这个文件。

修改前备份原文件。手动编辑请保存为 UTF-8，把全局开关写在 `[snippets]` 等表之前。正在听写时先结束当前会话，再检查下一句是否生效。

| 文件 | 用途 |
| --- | --- |
| `settings.toml` | 听写键、录音模式、格式转换、服务端口、模板与各类功能开关。原子写回并尽量保留注释 |
| `settings.lexicon.sqlite3` | 个人词库、别名、替换规则、学习证据与禁用应用记录（SQLite，含可能出现的 `-wal` / `-shm` 辅助文件） |
| `eval_cases.jsonl` | 仅在 `save_eval_cases = true` 时追加，保存符合条件的修改/撤销短词对用于本地评测 |

> 升级或迁移前请先退出常驻程序与设置窗口，备份整个数据目录。详细隐私与许可说明见[应用兼容性与隐私](windows-compatibility.md)。

## `settings.toml` 配置项

### 快捷键与录音

| 键名 | 默认值 | 取值范围 / 说明 |
| --- | --- | --- |
| `hotkey` | `"MOUSE5"` | 听写触发键。支持 `MOUSE4`、`MOUSE5`、`right ctrl`、`F1`–`F12`（解析时兼容 `xbutton1`/`xbutton2`） |
| `dictation_mode` | `"hold"` | `"hold"` 按住说话松手定稿；`"toggle"` 按一次开始、再按一次定稿 |
| `snippet_hotkey` | `""` | 语音模板触发键，留空禁用；不可与听写键冲突 |
| `toggle_silence_auto_stop` | `false` | 仅在非长篇的 `toggle` 模式下生效：连续静音后自动结束 |
| `toggle_silence_ms` | `3000` | 静音自动结束阈值，范围 `800–10000` ms（Beta.1 预设为 `1200` ms，升级保留已保存值） |
| `speech_stop` | `false` | 按次自动停录时启用 CPU Silero VAD。长篇听写独立尝试加载人声模型用于分段 |
| `long_dictation` | `false` | 长篇听写模式，手动结束并在端点结合停顿分段；优先于自动停录 |
| `recording_indicator` | `true` | 录音时在鼠标附近显示半透明提示动画 |
| `recording_indicator_opacity` | `0.70` | 录音提示不透明度，范围 `0.30–1.00` |
| `conservative_tail` | `false` | 设为 `true` 后使用完整的 3000 ms 解码补零。它不会延长麦克风录音时间 |
| `live_output` | `true` | 边说边输出实时预览；关闭后仅在定稿时写入 |

### 文字格式与识别

| 键名 | 默认值 | 取值范围 / 说明 |
| --- | --- | --- |
| `number_style` | `"math"` | `"off"` 保留汉字；`"arabic"` 转数字与百分比；`"math"` 同时转换加减乘除与等号 |
| `join_letters` | `"known"` | `"off"` 不拼接；`"known"` 拼接缩写表与自定义词；`"always"` 拼接所有独立单字母序列 |
| `join_spaced_uppercase` | `false` | 为 `true` 时合并未在缩写表中的连续大写单字母（如 `X Y Z → XYZ`） |
| `letter_words` | `[]` | 追加到缩写表的自定义词数组，例如 `["KVM", "GitHub"]` |
| `letter_hotwords` | `true` | 将缩写表提供给解码器作为热词 |
| `final_punctuation` | `true` | 规范中文标点附近空格并在定稿时补句号 |
| `remove_fillers` | `false` | 仅在定稿时去除独立成句、带逗号的填充词 |
| `hotwords` | `[]` | 每场都尝试加权的全局热词列表 |
| `context_terms` | `[]` | 仅在前文出现时才加入候选的热词列表 |
| `hotword_score` | `1.5` | 热词加权强度，范围 `0.1–5.0`；过高可能增加同音误识别 |

### 词库、学习与实验开关

| 键名 | 默认值 | 取值范围 / 说明 |
| --- | --- | --- |
| `learning_enabled` | `false` | 启用原生输入框静默自学习与个人词库维护 |
| `word_shortcuts` | `false` | 启用 `Ctrl+Alt+F5/F6/F7` 选词快捷键（与听写键/模板键占用 F5–F7 冲突时会提示） |
| `correction_shortcut` | `false` | 启用 `Ctrl+Alt+F8` 纠正上一句快捷入口 |
| `context_hotwords` | `false` | 主动读取光标附近有限文本挑选本场热词（不写入词库） |
| `polish_enabled` | `false` | 启用本机 Ollama（`127.0.0.1:11434`）标点润色，仅作用于符合条件的桌面定稿 |
| `pause_precompute` | `false` | 实验性：静音间隙提前整理纯文本格式化草稿 |
| `speech_repair` | `false` | 实验性：定稿前安全撤回明确口误与改口片段 |
| `save_eval_cases` | `false` | 将符合条件的修改/撤销词对写入 `eval_cases.jsonl` |

### 本机服务与模板表

| 键名 | 默认值 | 取值范围 / 说明 |
| --- | --- | --- |
| `server_enabled` | `false` | 是否启动内置回环 WebSocket ASR 服务 |
| `server_port` | `8766` | 服务监听端口（仅绑定 `127.0.0.1`，有效值 `1–65535`） |
| `server_idle_seconds` | `300` | 最后一条语音连接断开后释放服务端模型的等待秒数（`1–86400`） |
| `[corrections]` | 空表 | 手动精确替换表，格式 `"错词" = "正确词"`（迁移后主要在 SQLite 词库维护） |
| `[snippets]` | 空表 | 语音模板表，格式 `"口令" = "展开内容"`，支持 `\n` 换行 |

### 从旧版迁移时注意

- `correct_hotkey` 保留在旧配置冲突检查中。给它填写 F9 不会注册选区纠错。纠正上一句请看下方的 `Ctrl+Alt+F8`。
- `selection_clipboard`、`short_hold_ms`、`tail_grace_ms` 由迁移代码识别。当前桌面听写没有据此启用剪贴板兜底或松键后继续采音。松键时会排空已接收的音频并向识别器补零，具体见[技术架构](rust-architecture.md)。

### 最小配置示例

下面是可单独使用的示例。`F10` 用来触发示例模板，如果该键已被其他功能占用，请换一个。保留已有设置时只合并需要的键，避免重复声明表。

```toml
hotkey = "MOUSE5"
snippet_hotkey = "F10"
dictation_mode = "hold"
toggle_silence_auto_stop = false
toggle_silence_ms = 3000
number_style = "math"
join_letters = "known"
final_punctuation = true
learning_enabled = false
server_enabled = false
server_port = 8766

[snippets]
"插入日报模板" = "今日完成：\n遇到的问题：\n明日计划："
```

## 快捷键与托盘菜单

### 显式选词快捷键

前三个操作需要 `word_shortcuts`。纠正上一句单独受 `correction_shortcut` 和个人学习控制。

| 快捷键 | 作用 |
| --- | --- |
| `Ctrl+Alt+F7` | 记住选中短词（2–32 字符），加入个人热词 |
| `Ctrl+Alt+F6` | 临时记住选中专名（最多 8 个，30 分钟过期，切换应用清空） |
| `Ctrl+Alt+F5` | 忘记选中的词（按顺序撤销临时词、无关联快捷词或可核对的自动词） |
| `Ctrl+Alt+F8` | 纠正上一句（需另开 `correction_shortcut` 与学习，仅限可核对的原生输入框） |

### 系统托盘菜单

右键单击托盘图标可打开菜单。

| 菜单项 | 作用 |
| --- | --- |
| 取消听写 | 立即中止当前会话并丢弃未定稿音频 |
| 设置 | 打开同目录的 `ld-settings.exe` |
| 切换录音方式 | 空闲时在「按住说话」与「按次听写」之间切换 |
| 打开数据目录 | 打开当前配置所在文件夹 |
| 以管理员身份重新启动 | 提权重启常驻程序（用于与高权限窗口交互） |
| 退出 LocalDictation | 释放钩子、停止本机服务并安全退出 |

## 命令行与环境变量

### `ld-windows.exe`

| 参数 | 说明 |
| --- | --- |
| `--model-dir DIR` | 显式指定 X-ASR 模型目录（默认在程序旁及常见层级查找 `models`） |
| `--open-settings` | 不加载模型、不启动常驻实例，直接启动同目录 `ld-settings.exe` 并退出 |
| `--smoke-audio SECONDS` | 音频采集自检（`0.1–30` 秒） |
| `--wait-for-exit TOKEN` | 内部重启参数。由原进程提供身份标记，日常启动无需填写 |
| `--help` / `-h` | 显示命令行帮助 |

### `ld-settings.exe`

| 参数 | 说明 |
| --- | --- |
| `--settings PATH` | 指定 `settings.toml` 路径，词库路径自动推导为同目录 `*.lexicon.sqlite3` |
| `--correction` | 内部模式：通过 stdin/stdout JSON 协议启动纠错浮层 |

### `ld-replay.exe`

普通 WAV 模式输出声学识别事件，不执行桌面词库替换、改口或润色。在解压后的程序目录打开 PowerShell，将 `sample.wav` 换成自己准备的 16 kHz 单声道 PCM16 文件。

```powershell
$model = ".\models\sherpa-onnx-x-asr-480ms-streaming-zipformer-transducer-zh-en-punct-int8-2026-06-05"
.\ld-replay.exe --model-dir $model --audio ".\sample.wav" --threads 2 --jsonl ".\replay.jsonl"
```

可重复传入 `--audio` 和 `--hotword`。热词加权参数为 `--hotword-score`，词表文件可用 `--bpe-vocab` 指定。回放输出可能含转写文本，公开前请脱敏。

### 常用环境变量

| 变量名 | 用途 |
| --- | --- |
| `LD_SETTINGS_DIR` | 将配置与词库目录重定向至指定路径（测试隔离与便携部署常用） |
| `LD_MODEL_DIR` | 部分集成测试和开发回放使用此变量。普通 `ld-replay.exe` 命令仍须传入 `--model-dir` |
| `LD_VAD_MODEL` | 显式指定 `silero_vad.onnx` 文件路径（仍执行大小与 SHA-256 校验） |
| `LD_CAPTURE_WAV` | **仅限 Debug 构建**显式开启的当前会话音频抓取入口；Release 构建不包含此入口 |
