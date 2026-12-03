# 个人语音服务端与手机优先路线图

主力输入场景转向手机（CyIME）后，LocalDictation 将**个人语言资产、识别接口抽象与纠错学习闭环**收拢到服务端，Windows 鼠标侧键与手机端 CyIME 作为同一套经验底座的两个入口，不再为手机端维护重度魔改的输入法 Fork。

## 架构分工

```mermaid
flowchart LR
    C1["手机端 CyIME<br/>内置自定义语音 API（零魔改）<br/>+ 原生 Lua 纠错插件"] -->|WAV + 纠错上报| S
    C2["Windows 桌面端<br/>MOUSE5 侧键 + MyGo"] -->|本地会话 / 可选服务| S
    S["LocalDictation 个人语音服务<br/>Provider 契约 · SQLite 事件库 · 后处理"] --> P["可插拔 ASR Provider<br/>X-ASR CPU / 上游 OpenAI 兼容识别"]
    S <--> D["个人语言库<br/>*.lexicon.sqlite3 + 不可变纠错事件"]
```

- **CyIME 零魔改直连**：在 CyIME「设置 › 语音转文本 › 在线语音」填入 `local_dictation serve` 提供的 `/v1` 地址即可直接复用个人词库、数字和缩写转写。
- **CyIME 原生 Lua 插件（不改 APK）**：
  - `local-dictation-tool`：订阅 `text_committed` 记住最近语音上屏文本，在工具面板里支持查同音候选、编辑更正并回传 `/v1/corrections` 完成学习闭环；
  - `local-dictation-asr`：可选原生 Lua 语音插件，按需替换内置在线语音接口。

## 重新排期后的优先级

| 优先级 | 阶段与内容 | 对应 Issue | 状态 / 说明 |
| --- | --- | --- | --- |
| **P0** | 服务端语言核心 + OpenAI 兼容网关（Provider 契约、不可变事件 SQLite、`/v1/audio/transcriptions`） | #1, #3 | 本轮落地原型与单测 |
| **P1** | 手机端零魔改纠错闭环（服务端纠错对齐 + CyIME 原生 Lua 插件骨架） | #4 | 本轮落地接口与 `.xipk` 插件骨架 |
| **P2** | 音素检索、学习状态机与固定回归基准（服务端一次建设，双端共享） | #2, #5, #6 | 下一阶段主力 |
| **P3** | Windows 桌面侧键客户端按需收尾 | 原 P0 / P2 | 保留便携包与 MyGo，不再阻塞主线 |
| **P4** | 统计展示界面与隐私视图；**暂缓核心迁 Go 与 Windows 安装包签名** | #7, 原 P3 / P4 | Python 生态继续承担服务端迭代 |

## Mac 豆包并行录音

手机上传流式音频时，X-ASR 先回传预览，豆包通道就绪前的音频会排队。Mac 解锁且通道空闲时，伴随程序使用 CoreAudio 直接切换虚拟设备，并在确认设备开始录音后继续送音频。仍复用一个 TextEdit 暂存窗口。

本机用同一段合成语音实测三次，从伴随任务启动到确认录音就绪分别为 1323、837、849 毫秒，三次均输出完整句子。该指标不含手机开始采集的耗时，也不代表豆包定稿延迟。锁屏、用户正在操作桌面或通道已被占用时，仍允许 X-ASR 单独实时上屏。
