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
& $python -m local_dictation --model $model live --hotkey f8
```

把光标放进输入框，按住 **F8** 说话。临时识别文字直接打在光标处。模型改词时，只退格撤回变化的尾部并补打新文字，松手后用同一方式定稿。打字或点击、切换焦点会中止本轮上屏。关闭状态窗口即可退出。安装依赖和首次下载模型需要联网，语音识别在本机运行。运行源码无需构建 EXE。

### 更换按住说话的键

```powershell
& $python -m local_dictation --model $model live --hotkey MOUSE5
```

把 `MOUSE5` 换成 `MOUSE4`、`ctrl`、`left ctrl`、`right ctrl`、`F9` 等单键即可。程序打开时会接管所选键，`ctrl` 会占用两侧 Ctrl 并影响 Ctrl 组合键。可只指定右 Ctrl，保留左 Ctrl 的正常操作。详细行为见 [Windows 听写交互](docs/windows-dictation.md)。

### 本地纠错、上下文与模板

```powershell
& $python -m local_dictation --model $model live --hotkey MOUSE5 --correct-hotkey F9 --snippet-hotkey F10
```

先把示例设置复制到自己的目录再编辑，避免把个人词表写进 Git。选中原生输入框里的错词，按 **F9** 打开纠错候选；状态窗的「添加纠错」也能手动填写。按住 **F10** 说「插入日报模板」，松手后仅在口令匹配时填入模板。词表字段、默认设置位置、热词与延迟对比见 [离线个性化与长句稳字](docs/offline-personalization.md)。

## 模型与源码目录

脚本从 Sherpa-ONNX 的发布页下载带标点的中英 **X-ASR 480 ms INT8 流式模型**（约 134 MB），验证 SHA-256 后解压到 `models/`。也可直接下载同一归档，在本地解压，然后把 `--model` 指向包含 `tokens.txt`、`encoder.int8.onnx`、`decoder.onnx` 和 `joiner.int8.onnx` 的目录。样例音频随归档提供。[模型说明](https://k2-fsa.github.io/sherpa/onnx/x-asr/index.html#streaming-models) · [官方归档](https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-x-asr-480ms-streaming-zipformer-transducer-zh-en-punct-int8-2026-06-05.tar.bz2)

| 路径 | 用途 |
| --- | --- |
| [`local_dictation/core.py`](local_dictation/core.py) | 平台无关的 PCM 会话、流式预览和定稿事件 |
| [`local_dictation/sherpa_cpu.py`](local_dictation/sherpa_cpu.py) | X-ASR 的本机 CPU 解码 |
| [`local_dictation/windows.py`](local_dictation/windows.py) | Windows 录音、听写状态和差分上屏的协调 |
| [`local_dictation/win32.py`](local_dictation/win32.py) | Windows 热键、焦点检查和模拟键盘输入 |
| [`scripts/download-model.ps1`](scripts/download-model.ps1) | 下载、校验、解压固定版本模型 |
| [`docs/architecture.md`](docs/architecture.md) | Mermaid 架构、技术参考和验证记录 |

运行单元测试可执行 `& $python -m unittest discover -s tests`。自己的 WAV 需为 16 kHz、单声道 PCM16。模型、音频、运行时和构建产物保存在本地，仓库只跟踪源码与文档。可选的打包流程见 [Windows 便携包](docs/windows-portable.md)。
