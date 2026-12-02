# Local Dictation

Windows x64 优先的 CPU 离线听写实验。仓库独立于 CapsWriter、CyIME 和 BiBi。跨平台核心只定义 PCM 与文字事件，目前提供 Windows 适配。

## 运行

用 Windows x64 的 Python 3.14 创建虚拟环境，再执行 `.venv\Scripts\python.exe -m pip install -r requirements-windows.txt`。在 [X-ASR 模型页](https://k2-fsa.github.io/sherpa/onnx/x-asr/index.html#streaming-models) 下载并解压 `480ms-punct-int8`，把 `<模型目录>` 替换为解压出的文件夹。

```powershell
.venv\Scripts\python.exe -m unittest discover -s tests
.venv\Scripts\python.exe -m local_dictation --model "<模型目录>" wav "<模型目录>\test_wavs\0.wav" --partials
.venv\Scripts\python.exe -m local_dictation --model "<模型目录>" live --hotkey f8
```

WAV 模式读取 16 kHz 单声道 PCM16，输出中间结果、最终稿和耗时。交互原型在独立窗口显示预览。切到编辑器后按住 F8，说完松手。应用检测到焦点不匹配时，会把结果留在预览窗口，避免发送到另一个窗口。

[架构与验收](docs/architecture.md)记录现有结构、后续 TSF 设计和验证方式。

[Windows 便携包](docs/windows-portable.md)记录解压运行、构建和自测方法。
