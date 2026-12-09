# Halfvoice v0.2.1 与 LocalDictation 实时上屏策略比较（只读调研）

日期：2026-12-09。范围：Halfvoice `aimingeye/halfvoice` 固定 tag **v0.2.1**（commit
`38c087f235411c8638238e97e5e8a1768fdf5d2c`，Rust+whisper.cpp）对照本仓 gate59/60 后
`SafeEditTarget`（原生 Edit）与 `KeyboardTarget`（非原生，现 final-only，gate59 定案）。
方法注记：GitHub 插件调用在本会话不可达（工具参数生成损坏多次重试失败、子代理无插件工具），
改用只读浅克隆固定 tag 与公开_raw 文件核查；无音频上传、无 GitHub 写操作。GladiaFlow/eaRS/
voice-ime 仅附带定位，未实测。§6 为 W3 Windows 实测补记，不改变 §4 建议与默认策略。

## 1. 核心机制对照

| 维度 | Halfvoice streaming（默认关，`streaming.enabled=false`，step 600ms） | GladiaFlow live_typing（参考） | LocalDictation SafeEditTarget（原生） | LocalDictation KeyboardTarget（现状） |
|---|---|---|---|---|
| 稳定前缀何时写 | LocalAgreement-2：最近两次解码在词序列上自首一致（大小写敏感）的词即提交并立即键入（`src/streaming.rs:41` `feed`、`src/daemon.rs:909`）| 仅 server final 为 committed（append-only 前缀）；partial 为 provisional 可自由修订（`live_typing.rs:21`、`Screen::edit_to`）| partial 即时以已证自身 span 替换预览修订（`input.rs:233` `replace_own_text`，`typing_delta` 算后缀差）| partial 一律内部保留（`preview_write_step` Defer，`text_commit_plan.rs:1006`），final 一次写 |
| 提交后改口 | 已提交永不 retract：后续解码改写已提交位置被忽略，仅位置式追加 remainder（`streaming.rs:57` `finish`、`:77` `commit_through`）| committed（finals）永不删：edit 若需删 final 直接停会话；provisional 可退格重打 | 可在自身 span 内自由修订（含删改），以快照/选区/文档三重读回为证；不可安全删除的字符直接拒绝（`typing_delta.rs:37`）| 无已写预览可改；final 前身份/同元素/全文/选区位置全证才写 |
| final 补尾/去重 | final 解码的未提交部分位置式追加（`daemon.rs:1017`），已提交部分不去重校验、不回改 | Screen 以 grapheme 公共前缀算 backspaces+insert，committed 之前不删 | `typing_delta` 公共前缀+后缀差；替换后整文档读回核对 | final 单次写入，提交前 gate59 上下文门 |
| 焦点绑定 | **无**：注入即"打进当前有焦点的应用"（`src/inject.rs:1`），会话内不查焦点 | 会话开始捕获 `focus_owner`（前台 pid/HWND），每笔非空 edit 前复查，不等即停会话（`live_typing.rs:308,367`）| 每写前 `matches`（guard+IME+快照）+ 两次发送前复读（`input.rs:200,276` 一带）| 每写前 `identity_stable`（窗/pid/线程三元组，`input.rs:631`），final 另加 RuntimeId 同元素+全文+选区偏移（`input.rs:734`）|

## 2. 焦点切换：竞态与续写（重点核实）

- **Halfvoice 会继续向新目标写**。`Injector::type_text` 无目标参数、向"此刻有焦点者"发键/粘贴
  （`inject.rs:101`）；daemon 每步提交后直接 `type_text(piece)`（`daemon.rs:913`），全程无
  前台窗口/控件复查。用户中途 Alt-Tab，后续 committed 片段与 final 补尾都会打进新应用的光标处。
  唯一的过期保护是 ASR 侧 generation/job id（`daemon.rs:879` 丢弃过期解码结果），与写目标无关。
  "scratch that" 按计数对当前焦点应用盲打退格（`daemon.rs:1006`、`inject.rs:141`），换窗后会删新应用的文本。
- **GladiaFlow 是正确参照**：`run()` 起始捕获 `focus_owner()`，`type_target` 每笔 edit 前复查，
  变化即停整会话并记 `Report.stopped`（`live_typing.rs:308,367`）；仍存检查→键入的窄 TOCTOU，
  但窗口级已封死。桌面 pid/HWND 级别（窗内换字段不防，靠上层会话边界）。
- **本仓 Native**：每次替换前双复读+guard+IME+焦点 watchdog，TOCTOU 被压窄但跨进程不可消灭
  （代码注释自认，`input.rs:276` 附近）；窗内字段由快照选区/文档证明兜底。
  **KeyboardTarget**：partial 不写，final 写前同元素 RuntimeId+全文+选区位置三证；切窗/同窗换字段
  均拒绝（gate59 真机已证），无续写新目标问题。

## 3. 中文与混输

- Halfvoice 提交单位是空白切分词（`streaming.rs:89` `split_words`）：无空格中文整句即一个词，
  两次解码整句完全一致才整批提交，流式退化为"重复识别去抖"；标点粘连在词上须一致才提交
  （`world,`/`world.` 测试），大小写敏感。Formatter 先行（去填充词/替换/折空白/ASCII 标点前空格修正，
  `format.rs`），其不稳定会拖慢提交但已提交不回撤。不适合中文——我们不应照搬词单位。
- GladiaFlow 以 grapheme 公共前缀切分编辑（`common_prefix`/`Edit`），对中文天然适配；
  句界启发式（partial 无自有 start 时回推补句号/大写）在 cleaner 层处理，不进键入层。
- 本仓 native `typing_delta` 以字符公共前缀+不可删字符拒绝（`typing_delta.rs:44` 起），
  内部坐标全程 UTF-16；gate60 已证明端点移动必须以实际移动量为准，不能假设单位等价。

## 4. 两次确认仍可能改口时的取舍（建议）

- Halfvoice 取舍：提交即不可撤，错词留存，只能靠"scratch that"整段退格（且无校验）。实时性最高，
  正确性债务最大。
- GladiaFlow 取舍：只有 server final 算数才不可删，provisional 全程可改——把"确认"定义在
  服务端 final 而非本地两次一致，债务由 provisional 层承担。
- 本仓建议（不替换现有非原生定稿策略，仅供后续可选档位）：
  1. **默认保持 KeyboardTarget final-only**（现状正确性最强）。
  2. 可选开"稳定前缀预览"档：复用 gate57 `preview_write_step` 状态机，但把
     `advance_replaceable` 改为**逐写实证**——每笔外部写前 `proof_own_span` 同次证明
     （同元素 RuntimeId+选区文本+位置偏移，gate60 修正后的端点移动）；证明失败只 Defer，绝不盲追加。
  3. 提交规则取 Gladia/Halfvoice 之长：本地"两次一致"只决定 provisional→已提交的门槛，
     且只在段界提交（句末标点/空格/换行之后），混输以 UTF-16 偏移+grapheme 安全切点计量；
     已提交前缀永不静默改写；final 若回改已提交区，响亮拒绝并停留在产品内待处理——
     转纠错条处理为**待设计**（当前纠错条仅支持 gate61 的 pending 夹具确定性 Apply 与
     真实定稿后的限域纠错，尚不支持已提交前缀的回改入口），不得默认宣称可自动转交。
  4. 焦点规则取 GladiaFlow：会话捕获焦点所有者，每笔写前复查（窗/pid/线程 + 同元素），
     变化即停会话；已提交部分保留，未写剩余只在产品内保留待处理（如会话内暂存、等焦点恢复
     后由用户确认续写）或提示用户，**不自动写入剪贴板、不写日志正文，绝不打进新焦点**。
- eaRS（byteowlz/eaRS，Rust live transcription）：服务端流式发词，客户端 LiveWordBuffer
  缓存词块；文本以字典短语前缀结尾时继续持有（`ends_with_phrase_prefix`，
  `src/replacement.rs:156`），最长持有约 1.5s 后强制刷出（`max_phrase_hold`/
  `flush_if_expired`，`src/dictation/typing.rs:81,158` 一带），避免跨流事件的短语替换被截断；
  引擎另有 frontmost target 跟踪（`src/dictation/engine.rs:79`）。与早先误引的 dvjn/ears
  无可核实关联，已按用户指定仓库重核。
- voice_ime（kevinxuk/voice_ime，Rust+Sherpa-ONNX 离线中文输入）：按住说话期间只在悬浮预览窗
  显示中间结果、不键入目标（`src/preview.rs`）；松开后走纠错流水线（bigram 猜测→corrections
  精确覆盖为最终权威）+标点，再经 1.5s 预览窗（Esc 可纠正并自学习）才以 `enigo.text` 输出到
  光标（`src/output.rs`、README「纠错优先级」）。即"预览不落字+延迟定稿+纠错窗"对照；
  与早先误引的 shawnq-msft/voice-ime-app 无可核实关联。

## 5. 改变焦点时未写后续内容的回归标准（供后续档位验收）

1. 窗口切换发生在 partial 之间、partial 与 final 之间、已提交前缀之后（各一）：
   新目标文档逐字不变（含其原有选区/光标不被代打）、旧目标只保留已提交部分、
   剩余内容零键入新目标、响亮诊断（停会话原因）入日志。
2. 同窗换字段（另一空白/非空字段）：同上，且禁止以"同文档/同选区文本"放行（须同元素+同位置）。
3. 窗内光标移动/用户在自有 span 内打字/重复词选区移位：证明失败即 Defer/拒绝，不盲退格、不追加。
4. "scratch/纠正"类回退动作仅在同元素+选区文本+位置三证下执行；焦点已变时零退格落新目标。

结论：Halfvoice 的双解一致提交与 final 位置式补尾可借鉴，但其无焦点绑定、词单位提交与盲退格
不可移植到本仓正确性模型；GladiaFlow 的 committed/provisional 分层 + 每笔焦点复查 + 不可删 final
是更贴合本仓门禁的参照。先比较不换策略；是否开稳定前缀预览档，待 W3 gate61 处理链判定后另议。

## 6. W3 Windows 实测补记（2026-12-10 00:06 收尾，ZERO_INSTANCES）

- 官方 v0.2.1 ZIP 校验一致。
- Windows CPU／base.en／en 实测约 0.2x，低于 1.5x 门槛，自动回退 batch：本机量级下
  实时流式不成立（0.2x 为 W3 记录的解码倍率口径）。
- 录音仅约 2.8 秒；停止后约 6 秒，textarea 的 UIA 报告 15 字符 `20-inch Monday `，
  但页面回显为空，两处证据不一致。
- 不判定：实时成立、完整识别、焦点安全均不判定（证据不足）。
- 未完成项：切字段未测；harness／VS Code 未跑。源码无逐写焦点绑定为独立证据（§2）。
- 环境披露：Halfvoice 新配置与约 148MB 模型实际留在 `%APPDATA%\halfvoice`，未改既有配置。
- 借鉴结论（后续 Rust 原型候选，暂不动产品默认 final-only）：「两次一致稳定前缀」与
  「逐次核对同一焦点、变化即停」；本轮实测未改变 §4 的取舍与回归标准。
