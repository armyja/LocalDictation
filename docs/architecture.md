# Local Dictation 架构

> 本页记录历史版本。从 [旧版目录](../legacy/README.md) 执行 Python / Go 命令。当前 Rust 版见 [Windows 听写说明](../README.md)。

本文说明 Windows 单机离线听写。家庭服务和手机入口见 [家庭语音服务](home-service.md)，两端的数据分工见 [手机优先路线图](mobile-first-roadmap.md)。

## 做什么与为什么

面向普通 Windows x64 CPU 做一个默认完全离线的中文听写工具。用户可以边说边看到文字，松手完成定稿。把模型推理、会话和桌面适配隔开，以便以后换平台、换模型或按需接入云推理。

## 已实现的路径

```mermaid
flowchart TD
    W[Windows 麦克风和自定义热键] --> P[有界 PCM 队列]
    P -->|松手后补录一段真实音频| Q[补 1.2 秒静音收尾]
    Q --> S
    F[WAV 回放] --> S[平台无关的听写会话]
    S --> R[X-ASR 流式 INT8 CPU]
    R -->|中间结果和最终稿| S
    S -->|预览和定稿| T[纠错、数字与缩写转写、尾部稳定及模板匹配]
    T --> G[核对焦点和用户操作]
    G -->|位置仍有效| A[对比当前稿和上次已打文字]
    A --> I[模拟退格和 Unicode 键盘输入]
    G -->|用户操作或焦点变化| X[停止本轮上屏]
    C[用户词表、可读取的附近文本和缩写表] -->|本场热词| R
```

- `core.py` 定义 16 kHz 单声道 PCM、单次会话和预览/最终稿事件。核心不导入 Windows API 或模型运行时。
- `sherpa_cpu.py` 只接受本地模型文件。解码过程按端点保存稳定片段；松手后先补一段静音给出右侧上下文，再发出最终稿。
- `windows.py` 管会话和音频，`typing_delta.py` 计算尾部差分，`win32.py` 管热键、焦点和 `SendInput`，`tail.py` 决定松手后再读多少真实音频。录音回调只入队，模型在工作线程执行。音频积压或设备溢出时停止本次输入并报告错误。
- 所有控件通过同一条键盘路径上屏。对可读取的原生输入框，额外核对已有文本和选区。自绘控件依赖焦点与手动操作检测。编辑器若过滤或重排按键，差分路径无法保证其文本行为。见 [Windows 听写交互](windows-dictation.md)。
- 本地词表作用于预览和定稿。启用上下文热词时，Windows 读取有限的原生输入框上下文，匹配的词连同缩写表一起送入本场 X-ASR。见 [离线个性化与长句稳字](offline-personalization.md)。
- `numbers.py` 处理数字、百分比、地址和算式，`letters.py` 处理被拆开的英文缩写；两者都只改文字，不参与解码，配置见 [数字与算式转写](numbers.md) 和 [英文缩写](english-letters.md)。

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

计划在 Windows 使用 TSF 组合文本和编辑会话，提供更精确的跨应用选区和上下文读取。模型、上下文排序和局部复核可进一步移入独立工作进程。局部二次识别与文字整理仍待评估。macOS 和 Linux 暂无原生桌面听写客户端。Mac 上已有单独的家庭服务与豆包对照接收器。

## 怎么验证

1. 运行单元测试，验证预览去重、单次定稿和 PCM 边界。
2. 从 Windows 使用 X-ASR 公开样例 WAV，检查识别期间出现中间稿、最终稿非空、模型明确运行在 CPU，记录首个预览对应的音频位置和定稿计算耗时。
3. 在交互式 Windows 桌面打开原生文本框和浏览器输入框，按住 MOUSE5 说话，确认差分打入原输入框、松手定稿和换窗口时停止上屏。

## Windows 验证记录

- Windows x64 的 68 项单元测试全部通过（其中 5 项需要交互桌面）。Windows 实时入口可导入，Tk 版本为 9.0。
- 用 CPU 回放 X-ASR 的 `test_wavs/0.wav`，10.053 秒音频产生了多次带标点的中英混合预览，最终稿为「昨天是 Monday， today is 礼拜二， the day after tomorrow 是星期三」。
- 首个预览对应音频 1.6 秒处，定稿计算耗时约 100 至 122 毫秒，解码实时率约 0.10，本场热词 81 个。这里的 1.6 秒是 WAV 中的音频位置。定稿比早期的 72.3 毫秒慢，是因为加了 1.2 秒静音收尾，并默认走带热词的 beam search。
- 麦克风、鼠标侧键 和跨应用上屏仍需在 Windows 交互桌面验证。
- 句尾去字问题分两层：定稿时送入解码器的静音从 0.96 秒改到 1.2 秒，松手后额外读 0.16 秒已录音频，短句再补一段最多 0.8 秒的尾音。用 12 个两字词 × 3 种语速 × 3 种截断（共 108 段）走生产路径回放，旧设置丢了 11 次的末字，新设置一次未丢；定稿解码从约 78 至 82 毫秒升至 98 至 102 毫秒。

## 从源码复现

从源码运行的入口放在 README，方便在干净的 Windows 上复现。`scripts/download-model.ps1` 从 Sherpa-ONNX 发布页获取固定的带标点 INT8 模型，先校验 SHA-256，再解压到本地 `models/`。复测顺序是新建虚拟环境、下载模型、运行单元测试、回放上游 WAV。发布仓库只提交源码和文本文件。

## 参考资料

- [Sherpa-ONNX X-ASR 模型页](https://k2-fsa.github.io/sherpa/onnx/x-asr/index.html#streaming-models)提供 INT8 中英标点模型、分块规格和样例音频。
- [Sherpa-ONNX Python 流式示例](https://github.com/k2-fsa/sherpa-onnx/blob/master/python-api-examples/online-decode-files.py)用于核对音频分块、结果读取和尾部收尾。
- [Sherpa-ONNX 热词加权](https://k2-fsa.github.io/sherpa/onnx/hotwords/index.html)说明 Transducer 的解码配置和词元约束，是后续动态热词的参考。
- [Microsoft TSF 架构](https://learn.microsoft.com/en-us/windows/win32/tsf/architecture)说明文本服务与宿主应用的进程关系。[组合文本](https://learn.microsoft.com/en-us/windows/win32/tsf/compositions)说明如何实现可更新的预览，[编辑会话](https://learn.microsoft.com/en-us/windows/win32/tsf/edit-sessions)说明访问输入范围所需的文档锁。
- [Microsoft UI Automation 文本模型](https://learn.microsoft.com/en-us/windows/win32/winauto/uiauto-understanding-the-uiautomation-text-object-model)用于判断没有 TSF 接入的编辑器可以提供哪些文本和选区信息。
- [Seed-ASR 技术报告](https://bytedancespeech.github.io/seedasr_tech_report/)与[豆包语音热词及上下文文档](https://docs.volcengine.com/docs/doubao-voice/hot-words-and-context?lang=zh)用于理解上下文识别的产品目标。当前项目的识别仅使用本地模型。
