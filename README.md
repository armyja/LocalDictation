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

把光标放进记事本等编辑器，按住 **F8** 说话，松手提交。预览显示在独立窗口。如果检测到焦点控件变化，定稿会留在预览窗口。关闭预览窗口即可退出。安装依赖和首次下载模型需要联网，语音识别在本机运行。运行源码无需构建 EXE。

## 模型与源码目录

脚本从 Sherpa-ONNX 的发布页下载带标点的中英 **X-ASR 480 ms INT8 流式模型**（约 134 MB），验证 SHA-256 后解压到 `models/`。也可直接下载同一归档，在本地解压，然后把 `--model` 指向包含 `tokens.txt`、`encoder.int8.onnx`、`decoder.onnx` 和 `joiner.int8.onnx` 的目录。样例音频随归档提供。[模型说明](https://k2-fsa.github.io/sherpa/onnx/x-asr/index.html#streaming-models) · [官方归档](https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-x-asr-480ms-streaming-zipformer-transducer-zh-en-punct-int8-2026-06-05.tar.bz2)

| 路径 | 用途 |
| --- | --- |
| [`local_dictation/core.py`](local_dictation/core.py) | 平台无关的 PCM 会话、流式预览和定稿事件 |
| [`local_dictation/sherpa_cpu.py`](local_dictation/sherpa_cpu.py) | X-ASR 的本机 CPU 解码 |
| [`local_dictation/windows.py`](local_dictation/windows.py) | Windows 快捷键、麦克风、预览和上屏 |
| [`scripts/download-model.ps1`](scripts/download-model.ps1) | 下载、校验、解压固定版本模型 |
| [`docs/architecture.md`](docs/architecture.md) | Mermaid 架构、技术参考和验证记录 |

运行单元测试可执行 `& $python -m unittest discover -s tests`。自己的 WAV 需为 16 kHz、单声道 PCM16。模型、音频、运行时和构建产物保存在本地，仓库只跟踪源码与文档。可选的打包流程见 [Windows 便携包](docs/windows-portable.md)。
