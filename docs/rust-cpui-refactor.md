# LocalDictation：从 Python / MyGo 迁移到 Rust + CPUI

状态：Rust 重写分支已创建；P1 Rust X-ASR 回放 CLI 已在 Windows x64 构建，并与同版本 Python 基线完成对拍。当前进入 P2 Windows 听写闭环，其他平台不阻塞首版。

阶段输入与可复现基线记录在 [`benchmarks/rust-port/inputs.json`](../benchmarks/rust-port/inputs.json) 和同目录运行结果中。当前 Python 开发环境与 Windows 依赖声明版本不同，结果会分开标注。
建议仓库路径：`docs/rust-cpui-refactor.md`。

## 1. 决策和边界

**应用代码统一用 Rust。用 sherpa-onnx 的 Rust API 保留现有 INT8 X-ASR，用 Win32 做系统交互，用 CPUI 做按需打开的设置和词库页。** sherpa-onnx / ONNX Runtime 原生库仍可随包分发；不需要运行 Python、Go、Node 或 WebView，也不意味着把依赖库重写成 Rust。仓库原 Python 版本先作为对照和回滚版本；CyIME 的 Lua 是独立客户端，不是新 Windows 进程的依赖，不随本次迁移重写。

必须保持：离线 CPU 听写、按住 MOUSE5 边说边上屏、松手定稿、用户自己打字或切焦点时中止、安全保留已有个人词库。保留单一默认模型，不增加前台模型选择。首版不顺手改模型、纠错算法、快捷键语义或数据格式；否则改快了、改准了还是改坏了，很难归因。

## 2. 开工前：冻结 Python 基线

- 锁仓库提交、便携包版本、模型每个文件的 SHA-256、sherpa-onnx 版本、解码配置、线程数、PCM 分块、热词文件及 fixture 版本。模型体积不是运行内存。
- 从 [项目 README](https://github.com/armyja/LocalDictation#readme)、[provider.py](https://github.com/armyja/LocalDictation/blob/main/local_dictation/provider.py)、[core.py](https://github.com/armyja/LocalDictation/blob/main/local_dictation/core.py) 开始。现有 provider 已有 `AsrProvider`、`AsrSession`、能力标志与标准化结果，迁移它们的行为，不必重新造一套。
- 跑现有 [eval_replay.py](https://github.com/armyja/LocalDictation/blob/main/scripts/eval_replay.py) 和 [bench_ascend.py](https://github.com/armyja/LocalDictation/blob/main/scripts/bench_ascend.py)。保留固定回放、中文、中英混输、缩写、数字与热词、易误改反例；另留一批不参与规则开发的真实录音。ASCEND 用来评估混输，不代替自己的术语和操作场景。
- Windows 上分别记录：冷启动、托盘空闲、第一次按键到首个非空 partial、首字真实上屏、松键到定稿、连续听写后空闲、设置打开和关闭后。冷/热启动分别统计；同机器、同模型、同音频，报告 P50/P95、生成样本数及峰值。另记私有工作集、提交内存和进程树，不把虚拟内存或 DLL 总大小算成常驻实占。

**交付**：一份版本化的输入清单和机器可读基线 JSON。实时回放与尽快喂完的 RTF 分开记；RTF 不能代表真实按键体验。

## 3. P1：只做 Rust 回放，不引入 GUI

1. 建 Cargo workspace，第一期用 `core`、`asr-sherpa`、`app-windows` 三个边界即可；回放 CLI 可先作为单独 bin。暂不细分十几个 crate。
2. 先用 [sherpa-onnx Rust 流式 Zipformer 示例](https://github.com/k2-fsa/sherpa-onnx/blob/master/rust-api-examples/examples/streaming_zipformer.rs) 加载当前 X-ASR 的 encoder、decoder、joiner、tokens。对照 [X-ASR 模型文档](https://k2-fsa.github.io/sherpa/onnx/x-asr/index.html) 和仓库绑定的具体版本，核对标点、热词、搜索方法、片段结束和音频补尾。示例能编译不等于实际配置等价；如果安全封装缺少某项，先查 [C API](https://github.com/k2-fsa/sherpa-onnx/blob/master/sherpa-onnx/c-api/c-api.h) 是否暴露，再考虑窄 Rust FFI。
3. 输入默认 16 kHz、单声道、PCM16LE；回放先复刻 Python 的分块与定稿，不同时调整线程或缓冲。每个开始/取消/定稿事件带会话 ID；迟到事件丢弃。原始识别与格式化后文本分开记录。生产环境不默认保存文字或录音。
4. 比同一批 WAV 的 raw final、partial 事件、热词与延迟。若输出不同，先查模型文件、输入采样、搜索参数和补尾；不要靠事后纠错掩盖 ASR 差异。

**验收**：离线运行、无 Python 进程；固定回归样本 final 无未解释差异；单独记录 Rust 与 Python 的模型加载增量。没过这一关不做 CPUI。

### P1 验收记录（2026-12-08）

- Windows x64 原生 Release 构建、Rust workspace 测试和格式检查均通过；Sherpa-ONNX Rust crate 锁定 `1.13.8`，与 Windows Python 基线相同。BPE 词表生成与 Python SentencePiece 参考的 5,000 项逐字节一致。
- 使用同一 Windows 模型与 4 条固定 WAV，分别对比无热词、英文热词（`Monday`、`OpenCode`、`Redis`）和中文热词（`豆包`、`赵松源`、无效项 `蒸馏`）三组。输入 SHA-256、raw final、每个 partial 事件及顺序、首个 partial 音频时刻、endpoint 数量/顺序、有效热词数和音频时长全部一致；逐组脱敏记录见 [`benchmarks/rust-port/README.md`](../benchmarks/rust-port/README.md) 与同目录 JSON。
- 这是 4 条固定样本的功能对拍，不代表更大语料准确率或稳定性能结论。每组的解码中位数只描述这台 Windows 机器本次运行；不同机器或运行时的耗时不可直接比较。当前 Rust 对拍报告没有峰值工作集测量，因此不能据此声称 Rust 内存更低。
- Windows sherpa-onnx 使用 shared 原生库；发布时需把对应 DLL 放在程序可发现的位置。干净用户环境的便携包、录音设备和完整 UI 尚未验收。
- Rust 热词过滤现在能逐个丢弃缺少汉字 token 的词条，并保留同批其他有效项；尚未实现 Python SentencePiece 对 ASCII 子词与非汉字书写系统的逐词校验，具体差异会写入 CLI 每次运行输出的 `gaps`。

P1 通过后仍需按 P2 计划实现并验收 WASAPI、MOUSE5、上屏、托盘和取消闭环；本轮不代表 Rust 版已可替代现有 Windows 版本。

## 4. P2：Windows 听写闭环，不带设置窗口

- **录音**：优先调研 [CPAL](https://github.com/RustAudio/cpal) 的 WASAPI 后端和 [WASAPI 录音说明](https://learn.microsoft.com/en-us/windows/win32/coreaudio/capturing-a-stream)。设备回调只写入有界音频缓冲，不做解码、不阻塞 UI。独立工作线程做重采样和推理；明确溢出时取消或报错，不静默丢音。测试默认设备切换、48 kHz 双声道和拔麦。
- **侧键**：用 [windows-rs](https://github.com/microsoft/windows-rs) 对接 [LowLevelMouseProc](https://learn.microsoft.com/en-us/windows/win32/winmsg/lowlevelmouseproc)。回调只做快速过滤和事件投递；保留拦截 MOUSE5 以免浏览器后退的行为。对照现有事件规则测试重复 down、漏 up、长按、取消和退出清理。
- **上屏**：原样迁移已验证的注入策略，不把字符串追加误当作可改写 partial。参考 [SendInput](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-sendinput)、[KEYBDINPUT](https://learn.microsoft.com/en-us/windows/win32/api/winuser/ns-winuser-keybdinput) 和 [SetWinEventHook](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setwineventhook)。每次更新前核对会话和目标；同一窗口切输入框也要处理，不能只看前台 HWND。用户编辑或焦点不确定时停止注入，避免删掉用户已输入的字。验证中文和代理对、选区、有组合输入、浏览器、记事本及权限不同的窗口；不要声称 SendInput 能绕过 UIPI。
- **托盘和录音提示**：用 [Shell_NotifyIconW](https://learn.microsoft.com/en-us/windows/win32/api/shellapi/nf-shellapi-shell_notifyiconw) 和轻量原生窗实现；测试 Explorer 重启、多屏和不同 DPI。提示不抢焦点。推荐状态：Idle → Recording → Finalizing → Idle，任何阶段都可 Cancel，取消后不补写旧文本。

**验收**：只启动 Rust 程序就能完成「按住 → 实时上屏 → 松手定稿」。切焦点、用户编辑和退出场景必须做到零误上屏；验证侧键不误触浏览器后退。

## 5. P3：迁移个性化，再接 CPUI

先把词库、格式化、同音消歧、F9 反馈及模板迁为可独立测试的 Rust 模块。以现有 fixture 做金样，保留正例、负例、变体、抑制、缩写和数字格式。读取用户配置和词库时先备份，在临时目录验证读写与导入导出；保留未知字段或避免重写旧文件。不能承诺双向兼容时，用版本化副本，旧版本可直接恢复。用户未确认的候选不能自动写进个性化记录。

再做 [CPUI 的 hello、gallery 和平台说明](https://github.com/DEEIX-AI/cpui)。只接设置、个人词库和数据导入导出，不把识别线程、托盘或录音提示绑进 UI 事件循环。关闭设置不停止听写。先测中文 IME 组合和候选窗、键盘导航、100%/150%/200% DPI、列表滚动和反复开关后内存；删掉常驻动画。优先按需初始化；若 CPUI 进程内资源长期不释放，再测试「同一 Rust 可执行文件带 `--settings` 启动短命子进程」，由实测决定，不默认引入 IPC。

**验收**：关闭设置仍能听写；设置和词库不丢；连续打开关闭后内存无单调上涨。CPUI 阻塞时可以先交付托盘和 CLI，不拖住核心验证。

## 6. 模型扩展：留边界，不预建插件市场

| 层 | 负责什么 | 不负责什么 |
| --- | --- | --- |
| 音频入口 | 采样、分块、流控、时间戳 | 模型文件和文本规则 |
| Provider / Session | 会话生命周期、partial/final、明确声明热词等能力 | 托盘、按键和上屏 |
| 文本后处理 | 格式化、候选、用户词库、前后文消歧 | 直接控制录音 |
| 输入控制 | 目标检查、预览替换、最终提交、取消 | 硬编码模型类型 |

初版只实现 X-ASR。一种新的端点式模型若不能产出 partial，仅作为松手复核候选；首轮先做影子对照，不自动覆写原稿。其他模型先核查许可证、Windows CPU 后端、原生依赖、采样要求、冷热延迟、内存和混输/术语表现。只有确实引入第二种后端才把公共接口扩到它需要的地方。N-best、时间戳和 token 分数都是可选，不伪造。不默认启用云端回退。

## 7. P4：发布、测量与回滚

- 使用 [Cargo profiles](https://doc.rust-lang.org/cargo/reference/profiles.html) 的 release 构建，提交锁文件；先锁定依赖再优化体积。盘点 DLL、MSVC runtime、模型校验、CPUI 和 sherpa/模型许可。在干净 Windows VM 上用真实便携包入口试，不靠开发机已有的 PATH、Python 或缓存。检查中文目录、普通用户权限、无网、麦克风权限、缺模型和退出恢复。检查局域网服务与 CyIME 是否属于这次发布；未迁则明确兼容边界，不悄悄砍掉原有用法。
- 采集可参考 [Microsoft Process Memory Counters EX2](https://learn.microsoft.com/en-us/windows/win32/api/psapi/ns-psapi-process_memory_counters_ex2)；注意系统版本，旧版可用性能计数器。特别对比「ASR 未加载/已预热」和「设置未打开/打开/关闭」的增量。P95 留样本数；记录机器、版本、配置和波动。进程树里共享页别重复算作私有页。
- 默认保持模型常驻或预热，先实测。如果要省长期待机内存，后续比较延时释放和常驻，记录恢复后第一句首字耗时及是否丢开头；不要每次按键冷加载。
- 发独立预览包，与当前版并存但不要同时抢同一个全局快捷键；数据使用副本，回滚为关 Rust、启原版并恢复备份，不要求转换回旧格式。

**切默认的门槛**：固定语料无未解释退化；无误写到别的窗口；中英混输保留 MER 对照、误替换率和术语命中；同机 P95 首字/定稿不明显落后，空闲私有内存确实减少。可先把「P95 不慢于基线 10%」定为暂定门槛，结合重复测试噪声修订；不要在没测完前写进产品宣传。真机有限时优先验证浏览器、记事本、中文输入法和用户最常用的编辑器。

## 8. 建议拆成四个 PR

1. **PR 1：回放基线 + Rust X-ASR CLI**。相同模型、同一批音频、机器可读对照。第一阶段只做这一件事。
2. **PR 2：Windows 无 GUI 听写闭环**。WASAPI、MOUSE5、状态机、实时注入、托盘与取消。
3. **PR 3：词库和 CPUI 设置**。配置迁移、金样测试、关闭窗口资源验证。
4. **PR 4：便携包和发布门槛**。干净 VM、真机、离线校验、内存报告和回滚。

两个独立结论要分开：**Rust 版可用**，以及 **Rust 值得取代当前版**。前者靠功能回归，后者靠真实的内存与首字数据。
