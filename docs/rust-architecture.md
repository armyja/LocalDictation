# LocalDictation 技术架构（Rust 版）

桌面听写、设置窗口和本机语音服务各自负责什么？从一句话的流向看，麦克风样本进入有界队列，识别线程把预览和定稿发给桌面主线程。主线程在写入前核对目标。可选的语音服务使用独立识别器，把结果发回客户端，不操作桌面输入框。

本文对应 `main` 上的 Rust 版。旧版实现见 [Python 和 Go 架构记录](architecture.md)。

## 从哪里读源码

| 想查的问题 | 入口 |
| --- | --- |
| 按下、松开或取消时发生了什么 | [桌面事件循环](../apps/ld-windows/src/app/desktop.rs) 的 `run`、`on_hotkey` 和 `on_worker_event` |
| 句尾有没有丢音，定稿为何延迟 | [识别工作线程](../apps/ld-windows/src/app/recognizer.rs) 的 `feed_packet`、`finish_decode`，以及 [声学流](../crates/ld-asr-sherpa/src/lib.rs) 的 `finish` |
| 停顿后继续说，草稿如何失效 | [停顿试算](../apps/ld-windows/src/app/pause.rs) 与[改口判定](../apps/ld-windows/src/app/repair.rs) |
| 换窗口后怎样防止误写 | [目标选择](../apps/ld-windows/src/input.rs) 和[提交校验](../crates/ld-core/src/commit_guard.rs) |
| 词库和开关如何同步 | [词库存储](../crates/ld-core/src/lexicon_store.rs)、[设置读写](../crates/ld-core/src/voice_settings.rs) 和[设置窗口](../apps/ld-settings/src/lib.rs) |
| 服务何时加载或释放模型 | [WebSocket 服务](../apps/ld-windows/src/ws_server.rs) |

## 工作区结构

仓库是一个标准的 Cargo Workspace（Rust 2021 Edition，MIT 许可），按「纯逻辑核心 / 推理适配 / 桌面应用 / 验证工具」拆分：

| 成员 | 路径 | 职责与边界 |
| --- | --- | --- |
| `ld-core` | `crates/ld-core/` | 平台无关核心库，**不依赖任何模型运行时或 Win32 窗口实现**：PCM 分块与会话状态机、BPE 词表生成、格式化（数字/算式/缩写）、拼音与近音索引、上下文消歧、SQLite 词库（`SCHEMA_VERSION = 3`）、原子 TOML 读写、编辑学习、提交守卫（`CommitGuard`）与纠错协议 |
| `ld-asr-sherpa` | `crates/ld-asr-sherpa/` | `sherpa-onnx`（1.13.8）Rust 适配器：封装 X-ASR 480 ms INT8 `zipformer2` 流式识别、热词 `modified_beam_search`、端点检测与可选 Silero VAD（CPU 单线程，强制 SHA-256 校验） |
| `ld-windows` | `apps/ld-windows/` | Windows 常驻桌面客户端：系统托盘、鼠标/键盘低级钩子、麦克风采集与重采样、录音提示动画、识别工作线程、目标保护与差分输入、选词快捷键、纠错浮层协调、可选本机 Ollama 润色与回环 WebSocket 服务 |
| `ld-settings` | `apps/ld-settings/` | 原生图形设置与纠错浮层（基于 `cpui`）：9 页导航、按需刷新大词库、只读试句预览、只读监测常驻状态，以及 `--correction` 非抢焦纠错浮层模式 |
| `ld-replay` | `apps/ld-replay/` | 无 GUI 离线回放与评测 CLI：固定 WAV 流式解码、JSONL 事件输出与热词正反例矩阵测试（`hotword_matrix`） |
| `ld-edit-harness` | `apps/ld-edit-harness/` | Windows 输入目标验证工具与内置网页样例（`fixtures/input-targets.html`），用于独立回归各类控件的上屏、替换与换框保护 |

## 系统全景架构

```mermaid
flowchart TD
    Key["听写键或托盘"] --> UI["桌面主线程"]
    UI -->|"开启会话"| Decode["识别线程"]
    Mic["麦克风"] --> Buffer["有界采集队列"]
    Buffer -->|"重采样"| Decode
    Decode --> Engine["本机 X-ASR"]
    Engine --> Live["流式预览"]
    Engine --> Final["排空音频并定稿"]
    Final --> Format["词库、格式与可选改口"]
    Format -->|"符合条件时可选润色"| Check["目标与原文核验"]
    Live --> Check
    Check -->|"通过"| Write["目标输入框"]
    Check -->|"失效"| Stop["停止写入"]
    Settings["独立设置窗口"] --> Store["配置与词库"]
    Store -.-> Decode
    UI -.->|"只读运行状态"| Settings
    Local["可选回环服务"] --> Ws["独立的 X-ASR 实例"]
    Ws --> Client["语音客户端"]
```

## 一次听写的生命周期

```mermaid
sequenceDiagram
    participant UI as 桌面主线程
    participant ASR as 识别线程
    participant App as 输入框
    UI->>App: 确认焦点与可用目标
    UI->>ASR: 开始会话
    loop 录音期间
        ASR->>ASR: 接收与解码音频
        ASR-->>UI: 中间结果
        opt 已开启即时上屏且目标有效
            UI->>App: 更新预览
        end
    end
    alt 用户取消
        UI->>ASR: 取消并忽略迟到结果
    else 松键、再次按键或静音停录
        UI->>ASR: 结束本次录音
        ASR->>ASR: 排空队列、补零并完成解码
        ASR-->>UI: 本次会话的定稿
        UI->>App: 复核目标和可核验的原文
        opt 校验通过
            UI->>App: 提交定稿
        end
    end
```

录音结束和解码结束是两个步骤。停止录音后，工作线程仍要消费本次已收到的音频，处理剩余的不足一块的数据，再完成解码。用户取消时，会话编号用于隔离迟到结果。开始下一句后，上一句的预览和终稿不能写入新目标。

停顿试算只缓存本次会话的文字处理结果，继续说话或原文变化会使草稿失效。定稿时仍完成全部声学处理，核对原文与上下文后才能复用草稿。详见[改口与停顿试算](windows-speech-repair.md)。

## 核心子系统详解

### 1. 流式声学引擎与热词（`ld-asr-sherpa`）

- **音频输入**　sherpa-onnx 1.13.8 在 CPU 上运行 480 ms 的 INT8 X-ASR 模型。输入重采样为 16 kHz 单声道 PCM16，常规块为 40 ms（1280 字节）。使用标准模型目录的普通桌面会话首块为 30 ms，在 1600 ms 处重新对齐。这里的采样块与模型名称中的 480 ms 含义不同。
- **双解码策略**：无热词时使用 `greedy_search`；存在有效热词时切换至 `modified_beam_search`（`max_active_paths = 4`、`modeling_unit = "bpe"`、`hotwords_score = 1.5`）。
- **纯 Rust BPE 词表生成**：`ld-core::bpe_vocab` 直接解析模型目录内的 `bpe.model`（SentencePiece 序列化格式）生成 `bpe.vocab`，无需 Python 运行时。
- **端点与句尾**　端点检测使用识别器的 2.4 秒、1.2 秒和 20 秒规则。收尾时通常送入相当于 3000 ms 的零样本。标准模型的非模板桌面会话在已有非空识别尾段且没有启用 `conservative_tail` 时采用 2400 ms。补零在内存中完成，不会额外录音或按这些时长等待。
- **Silero VAD 观测器**：`speech.rs` 以 CPU 单线程、每 512 采样（32 ms）运行，加载前严格检查文件大小（`2,204,103` 字节）与 SHA-256，防止误加载不兼容文件。VAD 仅做停录判定，不丢弃或裁剪原始音频流。

### 2. 文本定稿与自学习（`ld-core`）

- **多阶段定稿**：`finalize_text` 依次执行词库替换、英文缩写合并（`formatting.rs`）、数字/百分比/算式转换（`to_arabic`）、标点规范与上下文别名消歧（`smart_correct.rs`）。
- **热词与近音索引**：`phonetic.rs` 内置拼音与声韵特征表，支持 1-shot 别名召回和上下文短语提取。上下文热词候选在内存中临时生成，不落盘。
- **受控编辑观察**：`edit_learning.rs` 与 `edit_watch.rs` 只在可验证的原生控件中比对定稿后 12 秒内的修改，通过位置指纹与双次一致读回过滤误判；规则被改回原词时自动触发撤销。
- **实验性改口模型**：`apps/ld-windows/src/app/repair.rs` 采用由 `scripts/train_speech_repair.py` 训练导出的整数权重逻辑回归模型（阈值 `2200`），仅允许在严格同类约束下删除已撤回的片段与提示词，不生成新文本。

### 3. 输入目标保护与纠错通道（`ld-windows/src/input`）

- **分层校验**　输入模块先选择可用的写入方式。标准 EDIT 控件可以核对选区和原文，再替换本次听写范围。键盘输入路径按可获得的焦点与输入代次信息校验，无法假定每个自绘控件都可回读全文。支持范围见[兼容性记录](windows-compatibility.md)。
- **原生纠错写回**：`ld-settings --correction` 以子进程启动，通过 `stdin`/`stdout` 行级 JSON 协议与常驻程序通信。用户确认纠错后，由常驻程序重新核对目标控件与预期原文切片，再通过 `EM_REPLACESEL` 精准替换。
- **崩溃与管道断开保护**：`ld-settings --correction` 在检测到父进程标准输入关闭时自动发关窗消息并退出，不会残留过期浮层。

### 4. 存储模型与设置同步

- **SQLite 个人库**：`settings.lexicon.sqlite3`（`SCHEMA_VERSION = 3`），兼容原有表结构与 WAL 模式，存储词条、别名、规则、搭配证据、抑制计数和禁用应用列表。按职责拆分为 `vocabulary`、`rules`、`editing`、`learning`、`context`、`history`、`maintenance`、`portable` 子模块。
- **配置写回**　设置页复用同一份文档快照。保存选项时在锁内重读当前文件、更新目标键并原子替换，写入成功后才更新界面。TOML 通过 `toml_edit` 尽量保留注释与未知字段。
- **只读状态通道**　常驻程序通过窗口属性公布听写键、模式、阶段和监听端口。设置窗口周期性读取，不通过此通道传递听写文本或控制命令。

### 5. 内置双协议 WebSocket 服务（`ws_server.rs`）

- **严格回环监听**：仅绑定 IPv4 `127.0.0.1`，不提供公网或局域网暴露；跨机访问应配合 SSH 本地端口转发（见[本机服务与隧道](rust-asr-tunnel.md)）。
- **冷启动与资源回收**：端口监听与健康检查不加载模型；仅在首次 WebSocket 握手成功后加载共享识别器。最后一条连接断开后按 `server_idle_seconds`（默认 `300` 秒）自动释放内存。
- **并发与写入限制**　最多 8 个客户端，单条消息上限 2 MiB，写入预算 2 秒。每个连接有独立的流和处理线程，识别器由服务侧共享。超时的连接会被清理。

## 进程与线程边界

- **常驻听写（`ld-windows.exe`）**：
  - 主线程：Win32 消息循环、托盘、钩子事件分派、目标核验与文本写入。
  - 识别工作线程：独占桌面 `XasrEngine` 与流状态，避免阻塞 UI。
  - 录音采集线程：仅读取音频并投入有界队列。
  - 可选 WebSocket 线程：与桌面识别器完全隔离，拥有独立引擎槽位和按连接工作线程。
- **设置窗口（`ld-settings.exe`）**：独立进程运行，关闭窗口不影响 `ld-windows.exe` 驻留。
- **Debug 隔离入口**：控制管道、实例锁和 `LD_CAPTURE_WAV` 录音抓取仅存在于调试构建中，Release 发布包默认剔除。

## 质量保障与验证分层

1. **纯逻辑与差分测试（`ld-core`）**：覆盖会话状态机、格式化、拼音索引、SQLite 兼容迁移、原子配置读写、提交守卫与编辑学习。
2. **模型与延迟回放**　普通 `ld-replay` 按块解码 WAV 并输出识别事件。`stream_probe` 另按原始语速向桌面工作线程送样，记录首字、回改和松键到内存接收的时间。设置页试句预览只检查文本规则。这些结果各有范围，详见[识别回放与评测](rust-dictation-benchmarks.md)。
3. **无 GUI 设置与纠错测试（`ld-settings`）**：使用 `cpui` 离屏画布测试双主题交互、万级词条重绘耗时与纠错浮层悬停暂停计时。
4. **交付物**　`scripts/windows/package_beta.py` 校验 x64 程序、模型与运行库来源、许可和 ZIP 文件清单。验证识别结果时还要解压后独立运行样例回放。详见[构建与打包校验](rust-windows-packaging.md)。

## 许可边界

仓库内 Rust 工作区自有代码遵循 [MIT 许可](../LICENSE)。打包分发的模型与第三方组件（X-ASR、Silero VAD、sherpa-onnx、ONNX Runtime、Rust 依赖）各自保留原许可，具体文件清单见[应用兼容性与隐私](windows-compatibility.md)。
