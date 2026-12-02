# Local Dictation 架构

## 做什么与为什么

面向普通 Windows x64 CPU 做一个默认完全离线的中文听写工具。用户可以边说边看到文字，松手完成定稿。把模型推理、会话和桌面适配隔开，以便以后换平台、换模型或按需接入云推理。

## 已实现的路径

```mermaid
flowchart TD
    W[Windows 麦克风和自定义热键] --> P[有界 PCM 队列]
    F[WAV 回放] --> S[平台无关的听写会话]
    P --> S
    S --> R[X-ASR 流式 INT8 CPU]
    R -->|中间结果和最终稿| S
    S -->|自绘控件的预览| UI[目标窗口浮层]
    S -->|兼容控件的预览和定稿| A[核对原控件和光标]
    A -->|原生输入框仍匹配| B[原位更新听写范围]
    S -->|浮层模式的最终稿| G[核对前台窗口和焦点控件]
    G -->|焦点匹配| I[向编辑器发送文字]
    G -->|焦点变化| X[收起浮层并停止上屏]
```

- `core.py` 定义 16 kHz 单声道 PCM、单次会话和预览/最终稿事件。核心不导入 Windows API 或模型运行时。
- `sherpa_cpu.py` 只接受本地模型文件。解码过程按端点保存稳定片段，松手时清空尾部并发出最终稿。
- `windows.py` 管麦克风、预览和上屏，`win32.py` 管热键和原生输入框。录音回调只入队，模型在工作线程执行。音频积压或设备溢出时停止本次输入并报告错误。
- 原生 Edit 和受支持的 Rich Edit 控件可在光标处预览，写入前会检查文本、光标和焦点。其他编辑器使用目标窗口内的非激活浮层。部分应用在同一 Win32 控件内切换编辑区域时不会更换控件句柄，原位组合文本和更广的覆盖仍需 TSF 适配。见 [Windows 听写交互](windows-dictation.md)。

## 后续边界

```mermaid
flowchart TD
    T[各平台的文本输入适配器] -->|快照与音频| S[本地语音工作进程]
    S --> R[本地流式模型]
    R --> E[稳定片段与可变尾部]
    E -->|预览| T
    E -->|结束时按需| V[有时间预算的局部复核]
    V -->|最终稿| T
    L[用户确认的本地词表] --> C[本次上下文与热词]
    C --> R
    T -->|选区确认| L
```

计划在 Windows 使用 TSF 组合文本和编辑会话，将预览限制在原输入范围，并在写入前再次检查选区。模型、上下文排序和局部复核由独立工作进程处理。首版未实现 TSF、工作进程隔离、动态热词、局部二次识别或文字整理。macOS 和 Linux 暂无原生适配器。云接口在这些本地能力之后考虑。

## 怎么验证

1. 运行单元测试，验证预览去重、单次定稿和 PCM 边界。
2. 从 Windows 使用 X-ASR 公开样例 WAV，检查识别期间出现中间稿、最终稿非空、模型明确运行在 CPU，记录首个预览对应的音频位置和定稿计算耗时。
3. 在交互式 Windows 桌面打开原生文本框和浏览器输入框，按住 F8 说话，确认预览位置、松手上屏和换窗口时收起浮层。SSH 会话只用于前两项。

## Windows 验证记录

- Windows x64 的三项单元测试全部通过。Windows 实时入口可导入，Tk 版本为 9.0。
- 用 CPU 回放 X-ASR 的 `test_wavs/0.wav`，10.053 秒音频产生了多次带标点的中英混合预览，最终稿为「昨天是 Monday， today is 礼拜二， the day after tomorrow 是星期三」。
- 首个预览对应音频 1.6 秒处，定稿计算耗时 72.3 毫秒，解码实时率为 0.090。这里的 1.6 秒是 WAV 中的音频位置。实际按键到预览的用时还需要在桌面计时。
- 麦克风、F8 和跨应用上屏仍需在 Windows 交互桌面验证。

## 从源码复现

从源码运行的入口放在 README，方便在干净的 Windows 上复现。`scripts/download-model.ps1` 从 Sherpa-ONNX 发布页获取固定的带标点 INT8 模型，先校验 SHA-256，再解压到本地 `models/`。复测顺序是新建虚拟环境、下载模型、运行单元测试、回放上游 WAV。发布仓库只提交源码和文本文件。

## 参考资料

- [Sherpa-ONNX X-ASR 模型页](https://k2-fsa.github.io/sherpa/onnx/x-asr/index.html#streaming-models)提供 INT8 中英标点模型、分块规格和样例音频。
- [Sherpa-ONNX Python 流式示例](https://github.com/k2-fsa/sherpa-onnx/blob/master/python-api-examples/online-decode-files.py)用于核对音频分块、结果读取和尾部收尾。
- [Sherpa-ONNX 热词加权](https://k2-fsa.github.io/sherpa/onnx/hotwords/index.html)说明 Transducer 的解码配置和词元约束，是后续动态热词的参考。
- [Microsoft TSF 架构](https://learn.microsoft.com/en-us/windows/win32/tsf/architecture)说明文本服务与宿主应用的进程关系。[组合文本](https://learn.microsoft.com/en-us/windows/win32/tsf/compositions)说明如何实现可更新的预览，[编辑会话](https://learn.microsoft.com/en-us/windows/win32/tsf/edit-sessions)说明访问输入范围所需的文档锁。
- [Microsoft UI Automation 文本模型](https://learn.microsoft.com/en-us/windows/win32/winauto/uiauto-understanding-the-uiautomation-text-object-model)用于判断没有 TSF 接入的编辑器可以提供哪些文本和选区信息。
- [Seed-ASR 技术报告](https://bytedancespeech.github.io/seedasr_tech_report/)与[豆包语音热词及上下文文档](https://docs.volcengine.com/docs/doubao-voice/hot-words-and-context?lang=zh)用于理解上下文识别的产品目标。当前项目的识别仅使用本地模型。
