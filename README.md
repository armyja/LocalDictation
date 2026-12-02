# Local Dictation

Windows x64 上运行的 CPU 离线听写工具。按住 F8 说话时显示流式预览，松手后把定稿送入原来的编辑器。当前实时听写支持 Windows，核心的 PCM 数据和文字事件与平台无关。

## Windows 从源码运行

安装 [Git for Windows](https://git-scm.com/install/windows) 和 [Python 3.14 x64](https://www.python.org/downloads/windows/)，保留 Python 的 `pip` 和 Tcl/Tk。以下命令在 PowerShell 中执行。可先切换到任意有写权限的工作盘。

```powershell
git clone https://github.com/armyja/LocalDictation.git
Set-Location LocalDictation
py -3.14 -m venv .venv
$python = '.\.venv\Scripts\python.exe'
& $python -m pip install -r requirements-windows.txt

$model = powershell.exe -NoProfile -ExecutionPolicy Bypass -File .\scripts\download-model.ps1
& $python -m local_dictation --model $model wav (Join-Path $model 'test_wavs\0.wav') --partials
```

上面的自检应该打出多行 `partial:` 和一行 `final:`。看到最终稿后，在同一个 PowerShell 窗口启动听写：

```powershell
& $python -m local_dictation --model $model live
```

把光标放进输入框，按住 **F8** 说话。临时识别文字直接打在光标处。模型改词时，只退格撤回变化的尾部并补打新文字，松手后用同一方式定稿。打字或点击、切换焦点会中止本轮上屏。程序常驻 Windows 托盘，右键菜单可以打开配置和退出。松手后还会再读一小段真实音频，短句最多 0.8 秒，避免「新歌」只剩「新」。安装依赖和首次下载模型需要联网，语音识别在本机运行。运行源码无需构建 EXE。

### 更换按住说话的键

从托盘打开配置，将 `hotkey` 改成 `"MOUSE5"`、`"MOUSE4"` 或 `"right ctrl"` 等单键，保存后空闲时生效。程序打开时会接管所选键，`ctrl` 会占用两侧 Ctrl 并影响组合键。命令行 `--hotkey` 适合临时覆盖，会优先于文件中的同一项。详细行为见 [Windows 听写交互](docs/windows-dictation.md)。

### 本地纠错、上下文与模板

选中错词按 **F9**，纠错窗口会填入原词，正确词可手填或从候选选择。托盘右键的「打开配置文件」会打开带注释的 `settings.toml`。把 `snippet_hotkey` 设为 `"F10"` 并添加模板后，按住 **F10** 说「插入日报模板」，松手时匹配并填入。字段与示例见 [离线个性化与长句稳字](docs/offline-personalization.md)。

英文缩写默认会被拼回去：说「我用 H T M L 写页面」得到 `我用 HTML 写页面`，缩写表同时交给解码器，多数情况直接就不拆。想一律拼接把 `join_letters` 设为 `"always"`，想自己补充缩写用 `letter_words`。见 [英文缩写](docs/english-letters.md)。

数字默认已经转成阿拉伯写法：说「一百加三等于一百零三」得到 `100+3=103`，说「百分之七十六」得到 `76%`，说「一九二点一六八点一点一」或「幺九二点幺六八点幺点幺」都得到 `192.168.1.1`，说「幺三八零零幺三八零零零」得到 `13800138000`。想保留汉字就把 `number_style` 设为 `"off"`，只转数字而保留「加」「等于」就设为 `"arabic"`。规则和边界见 [数字与算式转写](docs/numbers.md)。

## 模型与源码目录

脚本从 Sherpa-ONNX 的发布页下载带标点的中英 **X-ASR 480 ms INT8 流式模型**（约 134 MB），验证 SHA-256 后解压到 `models/`。也可直接下载同一归档，在本地解压，然后把 `--model` 指向包含 `tokens.txt`、`encoder.int8.onnx`、`decoder.onnx`、`joiner.int8.onnx` 和 `bpe.model` 的目录。`bpe.model` 是热词和英文缩写表切分词元用的，缺了会启动失败。样例音频随归档提供。[模型说明](https://k2-fsa.github.io/sherpa/onnx/x-asr/index.html#streaming-models) · [官方归档](https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-x-asr-480ms-streaming-zipformer-transducer-zh-en-punct-int8-2026-06-05.tar.bz2)

| 路径 | 用途 |
| --- | --- |
| [`local_dictation/core.py`](local_dictation/core.py) | 平台无关的 PCM 会话、流式预览和定稿事件 |
| [`local_dictation/sherpa_cpu.py`](local_dictation/sherpa_cpu.py) | X-ASR 的本机 CPU 解码 |
| [`local_dictation/windows.py`](local_dictation/windows.py) | Windows 录音、听写状态和差分上屏的协调 |
| [`local_dictation/tail.py`](local_dictation/tail.py) | 松手后的补录时长与安静判断 |
| [`local_dictation/numbers.py`](local_dictation/numbers.py) | 把汉字数字、百分比、地址和算式转成阿拉伯写法 |
| [`local_dictation/letters.py`](local_dictation/letters.py) | 缩写表，拼接被拆开的英文单字母 |
| [`local_dictation/personalization.py`](local_dictation/personalization.py) | 纠错规则、本场热词候选、模板匹配和 text 转写入口 |
| [`local_dictation/settings.py`](local_dictation/settings.py) | 带注释的配置读写、旧 JSON 迁移和变更检测 |
| [`local_dictation/win32.py`](local_dictation/win32.py) | Windows 热键、焦点检查和模拟键盘输入 |
| [`scripts/download-model.ps1`](scripts/download-model.ps1) | 下载、校验、解压固定版本模型 |
| [`docs/architecture.md`](docs/architecture.md) | Mermaid 架构、技术参考和验证记录 |

运行单元测试可执行 `& $python -m unittest discover -s tests`。`--model`、`--settings`、`--threads` 是全局参数，要写在 `wav` 或 `live` 之前。自己的 WAV 需为 16 kHz、单声道 PCM16。模型、音频、运行时和构建产物保存在本地，仓库只跟踪源码与文档。可选的打包流程见 [Windows 便携包](docs/windows-portable.md)。
