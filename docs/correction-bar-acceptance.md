# 纠错条（correction bar）W3 交互验收步骤（gate19+）

适用构建：当前 worktree 的 Debug 源码（含 `7cb401b` 纠错条接线、`04cbfe1` 学习门控/
touch 接线及其后的「学习暂停时 remember 响亮报错」修正）。本文只描述 W3 在交互桌面
上的可重复验收步骤；不改动产品代码，不改用户永久词库。

## 状态（2026-12-09）

- 多行 Edit（harness）apply/remember：已验证（W3 全文截图+confirm+关条，g41/g43/g46）。
- Store Notepad（RichEdit）apply：待 gate47 包最终证据（gate46 前各轮为写前拒绝或错位形态）；注入正文已验证。gate60：条 offered 后自动化点击未达（无 UIA 子元素+快照过期，无 diag corr action），选区修复未到达、正文与库原样，不计替换失败；gate61 确定性入口待 W3 一次真机判定处理链，GUI 点击可达性另行登记。
- Explorer/Edge/HTML：仅流程日志、未验实文，不登记通过。
- 安全拒绝（密码/只读/失焦）：单元+日志口径；真机复测待排期。

## 0. 前提与隔离（推荐路径，永久词库零触碰）

1. 清理旧实例：任务管理器结束所有 `ld-windows.exe`/`ld-settings.exe`，只留一个待测实例。
2. 设置隔离目录：`LD_SETTINGS_DIR=%TEMP%\ld-gate20-corr`。
   **CLI/隐藏控制台调用必须与目标实例使用同一个 `LD_SETTINGS_DIR`**：实例锁与
   控制通道按该目录定位，缺失时 CLI 报「未找到实例」——这是调用约定，不是产品
   选区 bug；gate33 W3 首跑即因此误报，设隔离变量后成功。
   **期望标识的口径（gate35 源码已定）**：`--test-target-pid/--test-target-class`
   与 `GetForegroundWindow()` 返回的**顶层窗口**比对（`win32::foreground_window`
   的类名/PID），不是 focused child。harness 示例：顶层类 `LDEditHarnessWindow`
   （focused child 为 `Edit`，不要传子控件类）：
   `ld-windows.exe --test-corr-fixture --test-target-class=LDEditHarnessWindow --test-target-pid=<harness进程PID>`；
   Store Notepad 示例：顶层类 `Notepad` + 该应用进程 PID。
   `ld-windows` 与 `ld-settings` 都经 `default_settings_path()` 读该变量，因此本次会话的
   `settings.toml` 与 `lexicon.sqlite3` 都落在隔离目录内；`LOCALAPPDATA\LocalDictation`
   下的永久词库完全不被读写。
3. 启动待测 `ld-windows.exe`（Debug），确认单实例、托盘图标可见。
4. 播放源：`models\sherpa-onnx-x-asr-…-2026-06-05\test_wavs\2.wav`（VB-CABLE 回环，与
   gate18 相同方式）。隔离目录 hotwords 为空 ⇒ 引擎无热词偏置；主触发夹具见第 2 节。

## 1. 播种临时词库（只在隔离目录内）

1. 用同隔离目录打开设置窗：`ld-settings.exe --settings %TEMP%\ld-gate20-corr\settings.toml`。
2. 「个人词库」页确认「启用个人学习」为开（保存编辑与 remember 都受该门控）。
3. 新增词条 `不认识`；点其「编辑」，在「整句替换变体（automatic）」框输入 `不然是`，保存。
   目的：让 `不然是` 进入 alias_candidates，使 `find_post_final_suggestion` 的 known_pair
   条件不依赖声学分数，候选可稳定召回 `不认识`。
4. 关闭设置窗（不影响主进程会话）。

## 2. 触发纠错条（gate23 起主路径 = 确定性夹具入口；2.wav 步骤降级为可选）

### 2.1 确定性入口（推荐，gate23）：`--test-corr-fixture`

该入口只绕开 ASR 与不稳定自动定稿，其余全部走生产共享路径：聚焦标准 Edit →
固定 post-format 文本经真实 final-commit（`offer_preview`）上屏 → 与真实 Finalized
完全相同的 suggestion → spawn 纠错 UI → IPC → apply/remember/cancel 链。**它只验证
纠错管线与 UI，不代表 ASR 测试。** Release 构建拒绝该 flag（控制通道本身 Debug-only），
Release 行为不变。

前提与第 0/1 节相同（隔离目录 + 播种 `不认识`/automatic `不然是`），另加：

1. 焦点放在一个标准 Win32 Edit（如记事本）空文档上；
2. 运行 `ld-windows.exe --test-corr-fixture`（一次性客户端，走既有控制管道）；
3. 预期：Edit 中出现固定文本（7 字符）、纠错条弹出、原词预填 `不然是`、候选含 `不认识`；
4. 日志核对（只记长度，不泄漏夹具全文）：
   `diag corr fixture: committed_len=7` 与 `diag correction bar: offered wrong_len=3 candidates=1`；
5. 第 4 节四动作矩阵与第 5 节学习暂停分支照此入口各跑一次（apply 的选区替换发生在
   真实 Edit 上；remember 写隔离 DB）。

边界与已知差异：
- 该入口不经过 HoldHotkeyMachine（物理按键会话 id 不受影响）、不经过识别线程、不武装
  12 s 学习观察窗（学习观察窗属 ASR 定稿后行为，不在本入口范围）；
- 夹具文本与门槛：唯一错词 `不然是`、尾长 7 ≤ 24、alias known_pair 召回 `不认识`，
  三门槛由 Mac 单测 `corr_fixture_satisfies_unique_tail_and_candidate_recall` 钉住；
- `ld-settings --correction` 配固定 init/回复只能验证 UI 协议本身，**不覆盖主进程集成**；
  本入口才覆盖主进程集成。

### 2.2 可选：2.wav + `不然是`→`不认识`（旧主触发，降级）

触发夹具复核结论（2026-12-09，按 `find_post_final_suggestion` 的三个门槛逐项核算）：

| 候选 WAV | 实测输出中的错词 | 唯一性 | 尾长（UTF-16 units） | 结论 |
| --- | --- | --- | --- | --- |
| `0.wav` | `礼八二` | 唯一 | 33（自 `礼八二` 起至句末） | **不可用**：尾长 33 > 24 |
| `2.wav` | `平凡的` | 出现 2 次 | — | **不可用**：重复错词被唯一性门槛跳过 |
| `2.wav` | `不然是` | 唯一 | 22 | **主触发** |

1. 播放 `test_wavs\2.wav` 一次完整会话（按住/CLI TriggerDown 均可；本步骤只验证纠错条，
   不验证物理热键）。gate18/20b/21 的 Windows 实测输出为
   「就是平凡的啊， 不然是记下来， frequently 平凡的」，其中 `不然是` 唯一且尾长 22 ≤ 24。
2. 定稿上屏后，预期弹出标题为「刚才的听写」的纠错条窗口：
   - 「原词」框预填 `不然是`；
   - 候选按钮含 `不认识`；
   - 按钮：应用并记住 / 仅应用 / 仅记住 / 取消。
3. 日志核对（`%LOCALAPPDATA%\LocalDictation\logs\ld-windows-debug.log`）：
   应有 `diag correction bar: offered wrong_len=3 candidates=1`（只记长度与候选数，
   无音频与转写内容）。
4. 已知首发差异（照实记录，不算失败）：Python 纠错条 4500 ms 自动消失；Rust 首版纠错条
   保持打开直到用户操作或关窗。W3 在验收记录里注明该差异即可。

### 2.3 确定性 Apply 入口（gate61，只验处理链）

CPUI 条窗口（`LocalDictationP2Window`）为即时模式自绘、无标准 UIA 子元素，外部 UIA Invoke
不可用（gate39 已记）；gate60 W3 以 OCR 坐标 SendInput 未观察到任何 `diag corr action`
（自动化快照过期），该结果不登记为替换失败或物理点击已坏。gate61 加 Debug 专用确定性入口，
只验处理链，GUI 点击可达性另行登记：

1. 同隔离实例下先按 §2.1 以 `--test-corr-fixture` 注入并弹出条（`offered wrong_len=3`）；
2. `ld-windows.exe --test-corr-apply`（同一 `LD_SETTINGS_DIR`、隐藏控制台发起）：客户端不带
   词、窗口或参数，主进程仅对当前 pending 夹具转发预置首候选 `Apply{remember:false}`，进入与
   UI 点击相同的请求链（目标/焦点/选区证明与写后读回不变）；
3. 验证信号（日志）：`diag corr fixture apply: received decision=SendPresetApply` →
   `forwarded preset apply remember=false` → `diag corr action: apply ...` →
   `diag corr replace: ok` → `diag corr reply: action=apply_result close=true`；条关闭文案
   「本次已改正；没有写入个人词库」，文档精确「不认识记下来，」，隔离词库无新增；
4. 范围锁：无活动夹具、重复调用、条已关闭（liveness 清除）均响亮拒绝
   （`decision=Refuse*`／`refused expired`）；真实 ASR 条不注册 pending，同样拒绝；
   Release 不开放（控制通道 Debug-only）。本入口不能指定任意词、任意窗口或 remember。

## 3. 备用触发与阻塞声明

- 备用 A（主触发重跑一次）：ASR 对同一 WAV 确定性；主触发未弹出时先核对日志有无
  `diag correction bar: offered` 行，再重跑一次 `2.wav` 会话确认非偶发。
- 备用 B：主触发弹出过但候选为空 ⇒ 记录 `diag correction bar` 行与设置窗词库页截图后停止，
  交回 W1 判定召回链（不盲改码）。
- **阻塞声明**：在首发输入范围（标准 Win32 `Edit`、既有 0/1/2/3.wav）内，除 `2.wav`+`不然是`
  外没有同时满足「唯一错词 + 尾长 ≤ 24 + 候选召回」的可靠触发夹具；若主触发与备用 A 均
  失败，本验收项记为阻塞（需新录音或放宽产品门槛，二者均超出本轮范围），不盲目扩大门槛。

## 4. 四种动作的验证矩阵（每种动作各跑一次完整会话）

操作方式（gate24 起）：**用 UIA 按精确按钮名 Invoke**（「应用并记住」「仅应用」
「仅记住」「取消」），不用固定 Tab 次数；每步先确认当前候选列表、目标输入框与
主进程响应（日志 `diag corr action/replace/remember/reply` 行），再点下一步。
任一步无法确认按钮归属或响应时，该动作记「未测」，不得推测。

gate47 Unique 后拒绝分支拆实：W3 gate46 终态（arm bound ct=50030、match=1 Unique，
仍报「元素身份不可唯一核验」）定位为 `resolve_saved_element` 重新枚举把同一元素按多路
重复算多份（focused pinned + 子树walk 各返回一次 → len=2 → None）。修复：保存的
RuntimeId 即元素身份，重复引用经窗口归属核对后折叠（归属不符记 conflict 并丢弃）；
`ResolveOutcome{raw/distinct/compare_conflicts}` 入诊断 `diag corr apply resolve element:`；
写前焦点核验独立记录 `diag corr apply focus precheck: match=`，不以 Unique 或身份匹配
代替安全核验；单一快照持实际元素引用用于选区/整值/后读。

gate46 arm 身份捕获经焦点 HWND 直接绑定：W3 gate45 终态证明 apply 时真实 Document
(ct=50030 tp=true vp=true) 存在且候选可见，但 arm `saved=false` → 首要缺口在捕获阶段。
gate46：`capture_element_identity(window, focus_hwnd)` 用 `ElementFromHandle(焦点子
HWND)` 直接绑定，仅当该元素 native handle==焦点 HWND 且根祖先==目标窗口且 RuntimeId
可读时保存（证明与当时前台焦点同一元素）；不从 apply 时首个 Document 反推。`ensure_com`
在每个 UIA 入口幂等初始化 COM（arm 线程公寓未初始化是 saved=false 的首要嫌疑）。
阶段化诊断 `diag element identity capture stage: stage/init_hr/element_hr/native_match/
root_match/control_type/runtime` 全数字/布尔；失败回退定点焦点元素并记 stage。
写前焦点/同元素/选区或整值校验与后读失败不记忆保留。

gate45 候选控件类型与一次性判别诊断：W3 gate44 终态（staged 全 0、element_control=
50032=Window、focused_root_match=true，但树探针 focused/top/edit=none、candidates=2
verdict=None）。核对 SDK 常量：Document=50030、Edit=50004、Text=50020、Window=50032；
Notepad 的 RichEdit 子控件是 **Document**，旧搜索只找 Edit 故 edit=none。gate45：候选
搜索扩到 {Edit,Document,Text}；同一元素多路重复按 RuntimeId 去重（勿挑首个、勿放宽
身份/焦点/全文核验）；ElementIdentity 携带控件类型与 Pattern 可用性；arm 记
`diag element identity capture: saved=…`；apply 记 `diag corr apply candidates:
match=… dup=… saved=(ct,tp,vp) candidates=…` 与树探针 `focused_present`，一轮区分
"arm 未保存/候选无 RuntimeId/匹配数/同元素重复/Pattern 实际不可用"五类。

gate44 阶段化只读诊断 + 子控件句柄定点修复：W3 gate43 终态（树探针全 none、
candidates=0、写前拒绝；native 实拍通过）要求先实证定位探针全 none 的原因。gate44：
`staged_probe` 记 CoInitializeEx/CoCreateInstance/ElementFromHandle/GetFocusedElement
各阶段 HRESULT（数字）、线程 id 与定点匹配布尔，不记文本；`focused_element_pinned`
改用 `GetAncestor(handle, GA_ROOT)` 比较根祖先——子编辑控件的 CurrentNativeWindowHandle
是子 HWND 而非顶层窗口，旧比较恒假（疑似探针全 none 与 candidates=0 的根因之一）。
对照外部 CUA 同目标可读 Document value：其客户端自初始化 COM 且走句柄/树遍历。
同元素绑定、写前校验与误记忆阻断保留。

gate43 同元素安全绑定 + 只读树探针：W3 gate42 终态（真实 Store Notepad 两路
TextPattern 均 false → anchor=NoDocument 写前安全拒绝）证明窗口树方案在真实 Notepad
未提供 TextPattern，固定身份修复不等于 Notepad 替换已具备能力。gate43：arm 时保存
焦点元素 RuntimeId+窗口归属（`capture_element_identity`）；apply 时候选路由（定点焦点/
顶层/深度 3 Edit）收集身份，纯 `resolve_element_verdict` 要求唯一匹配（同窗两控件同文
→ Multiple 拒绝；失焦/重建 → None 拒绝）；写前重验焦点归属指向该元素；路线由元素实际
Pattern 决定（纯 `apply_route_verdict`）：TextPattern→选区端点+读回+按键；Value-only→
整值 splice+同元素前后读回；两者皆无→按键前拒绝并记录能力缺口；后读只接受同元素证据。
只读探针 `diag uia tree probe: focused/top/edit control/text_pattern/value_pattern`
区分 Value-only、Document 控件类型、层级与 Pattern 实际可用性。

gate42 文档读取改走目标窗口路由 + 片段锚定：W3 gate41 终态证明 Store Notepad 的 UIA
Document 外部工具可读、产品 `GetFocusedElement` 读不到——纠错条打开时持有全局焦点，
焦点路由回答的是条（无 TextPattern），而外部工具从句柄走元素树。修复：文档读取先焦点
路由、失败回退 `ElementFromHandle(目标窗口)` + 深度 3 的 Edit 子控件搜索（纯
`apply_fragment_anchor_verdict` 以自有写入片段锚定坐标，+1 测试含非零偏移/片段漂移/
偏移不符/无文档）；只读能力探针 `diag uia capability probe: focus_text_pattern=…
window_text_pattern=…` 记录产品实例与外部工具的差异；选区端点移动+读回、整文档后读核验、
按键前拒绝全部保留。

gate41 键盘 apply 改为可核验 UIA 通道：W3 gate40 终态（注入正确、终文「不然是不认识来，」、
日志自报 replace ok/remember ok）证明按键计划的发键完成不能代替实际选区与正文读回。
改为：precondition = 捕获文档 == 当前文档 且 span 携带错文（纯 `apply_precondition_verdict`，
+1 测试含偏移不符/能力缺失/后置失败不记忆）；`select_document_span` 以 range 端点移动选区
并读回核验（无偏移补偿）；发键替换后整文档读回与期望拼接比对（`apply_post_verdict`）；
任一未证即按键前拒绝或替换后响亮失败、不记忆。能力不足（无 UIA 文档）明确拒绝 apply，
保留正常听写插入与 native 严格校验。

gate40 键盘 span 按键计划修复：W3 核图证实 Notepad 终文「不然是不认识」（6 字）而日志
span 0..3/delete=3——`send_unicode_backspaces_then(to_reach_end+delete_len)` 的退格
朝 span 方向**删除而非移动**，保留后缀计算失效。修复：纯 `caret_key_plan(written_end,
span_start, span_end)`（LEFT 移动 + Shift+LEFT 选择 + 单 Backspace 删除选择；+1 测试
覆盖首部错词带标点后缀、非零文档偏移、span 贴边、越界）；`send_caret_plan_then_text`
按此发键。定位/结果不可靠验证时不宣称成功：keyboard 档无读回时 provenance 诊断照记，
状态语义不变。native 路径与既有安全门不动。

gate39 native 替换常量修复 + 候选按钮口径：W3 gate38 证据「替换后读回核对失败」根因
是 `replace_selection_em_replace` 发送 **0x00B4（EM_SETRECTNP，不改文本）** 而非
EM_REPLACESEL 0x00C2（gate26 起注释写错常量）⇒ 文档未变 ⇒ 后读回核对响亮失败、不记忆、
不关条（安全行为正确但能力无效）。修复：`win32_ops::EM_REPLACESEL=0x00C2` /
`EM_SETRECTNP=0x00B4` 常量钉住 + 名称映射 + 纯测试；失败分支加
`diag replace readback: before_len/after_len/expected_len/span/replacement_len` 固定
数值诊断；读回本就有 snapshot_bounded 有界重试（readback transport retry）。
**候选按钮 UIA Invoke 无效 = CUA 能力问题，非产品缺陷**：纠错条为 cpui 0.1.4
即时模式 owner-draw UI，候选按钮非 Win32 BUTTON 控件，UIA Invoke 不映射到
`ui.button(...).clicked()`；产品绑定抽为纯 `CorrectionApp::select_candidate`
（+1 测试）可回归；W3 鼠标点击或 UIA SetValue 均为受支持路径。

gate38 坐标映射修复：W3 gate37 Notepad 拒绝「纠错选区不在自有写入片段内」根因是
**坐标空间错配**——suggestion 的错文 span 在夹具文本内相对偏移（0..3），而自有写入
片段在文档坐标从残留文档 caret（7）起算；纯 `absolute_span(write_offset, rel_start,
rel_end)` 映射（+1 测试），EditTarget::absolute_correction_span 按各 tier 写入偏移
（native prefix_len / keyboard written_start）换算，不可映射时响亮记
`diag correction bar: span unmappable` 并不出条。**空白 Notepad 复现步骤**：新开未保存
Notepad 窗口 → 截图/读回确认空文档与 caret → 注入 fixture 一次 → 核 visible 精确文本
与 span 0..3 → apply+remember；不复用 gate35 残留文档。

gate37 apply 身份判定时序修复：W3 gate36 harness 证据显示 preflight/commit 前身份稳定、
focus_restored=true，apply 仍 identity_stable=false——根因是身份判定在**焦点恢复之前**
执行：纠错条持前台期间目标线程的 GUIThreadInfo.focus 可读为 0，`thread_focus_exists`
假阴 ⇒ LoudFail。修复：apply 先做有界焦点恢复（经 GetForegroundWindow 验证），再评身份
三元组 + 线程焦点存在；并加 `diag identity check: expected=… current=… focus_exists=…`
纯数值/布尔诊断（`format_identity_diag`，+1 测试）。**gate36 不能证明 native edit
apply**：该轮 harness focused_hwnd==顶层 LDEditHarnessWindow（无独立 Edit 子控件持焦），
classify 按类名门走 keyboard-only；但其 EM_GETSEL/WM_GETTEXT 实际可读（selection
source=edit-messages），记录为后续 native 能力扩展候选（EM 探针），本 gate 不放宽。

gate36 Store Notepad（RichEditD2DPT）apply 缺口收口：W3 证据 identity_stable=false /
readback=edit-messages 与 WM_GETTEXT len=0 矛盾 / uia_span=false 三因定位——① identity
采样用了 GetForegroundWindow：纠错条打开即夺前台 ⇒ apply 时恒 false；改为**目标派生
身份**（目标顶层窗口 + pid + UI 线程 + 该线程焦点存在性，`win32::target_identity` /
`thread_focus_exists`），纠错条夺前台不再破身份（纯测试钉住）；② RichEdit D2D 对
WM_GETTEXT 返 0 但 `snapshot_bounded` Ok ⇒ `facts.edit_messages` 假真；读回 provenance
改纯 `readback_provenance_label`：读回长度 < 已写长度 ⇒ `none`，不冒充 edit-messages
（+1 测试）；③ uia_span=false 属正确行为（arm 时选区为折叠 caret ≠ 错文），修复①后
走 KeyboardCaretProof 退格+Unicode 路径。fail-loud/不记忆/不关条/不放宽安全门均不变。
真实 RichEdit/TextPattern 的交互验证需 Windows 轮次（W3），Mac 交叉检查不能驱动 UIA。

gate35 按已验证 tier 分派 apply + 夹具前置：apply 不再无条件走 EM 控制路径——
native 保持严格选区/读回校验；keyboard 档经 `KeyboardApplyState`（身份三元组 +
自有写入片段 + UIA 选区）走纯 `corr_apply_mechanism` 分派：UIA TextPattern 选区
等于期望错文时用 text-pattern 证明，否则需 identity 稳定 + 有界焦点恢复经
GetForegroundWindow 验证 + 自有写为最后写，三者齐备才退格+Unicode 替换自有片段内
的错文；任一证明缺失响亮失败、不记忆、不关条。keyboard 档不再对不透明句柄发
EM_SETSEL/WM_GETTEXT/EM_REPLACESEL。夹具增加 intended-target 前置
（`--test-target-class=`/`--test-target-pid=` 经控制线 `corr <pid> <class>` 传递）：
foreground=0 或 pid/class 不符在任何 SendInput 前停止并响亮报错；`diag fixture
preflight:` 行只记布尔与 verdict。committed_len 改名 `injected_len` 并附
`readback=none|edit-messages|text-pattern`，无读回不表示成功。span-check 诊断改
note() 进文件日志。

gate32 W3 终态分支判定：五次拒绝（harness/Store Notepad/Explorer/Edge textarea/omnibox
未输入）的产品侧根因是 **CommitGuard 的 control==0 零值检查**：gate31 把 keyboard 档
guard 钉成 control=0 后，`allow_commit` 的 `self.target.control == 0` 分支恒拒
UnknownTarget ⇒ 连 open 都过不去（`diag corr fixture target: … 无法确认目标输入框`）。
焦点取样本身无误：`gui_thread_focus` 用全局 `GetForegroundWindow` + 该线程
GetGUIThreadInfo；产品采样瞬间 Terminal（CASCADIA_HOSTING）确为前台（W3 的客户端从
Terminal 发起会抬起该控制台），属测试流程夺焦而非产品 API 错误。修正：control==0 改为
「window 钉住」契约（window 零值与前台漂移仍响亮拒绝，control 漂移交给调用方身份三元组）；
native 档 control≠0 保持严格零值/变化检查。W3 控制序列修正：fixture 客户端以隐藏控制台
发起（`Start-Process -WindowStyle Hidden` 或隐藏宿主），目标应用保持前台后再发命令。

gate31 共享失败路径收口（transient HWND）：W3 终态证据（g31-round-seg.txt）显示
标准 Edit harness 与 Store Notepad 前台均 3 次同形态失败：捕获的 focused HWND
（InputSite.WindowClass，控制台宿主/Store 输入站点窗口）**在捕获后毫秒级被重建**，
`WM_GETTEXTLENGTH/EM_GETSEL code=1400 window_alive=false` ⇒ 任何对捕获 HWND 的
消息读回与原始句柄身份比较都会失败。修正：keyboard 档身份改为稳定三元组
（前台顶层窗口 + 进程 + 线程，`win32::focus_identity` + 纯
`text_commit_plan::identity_verdict`），HWND 变化单独不失败；CommitGuard 只钉顶层
窗口；捕获 HWND 死亡时（`is_window=false`，记 `diag window liveness:` 行）不再强制
消息读回/选区核对，自有文本替换退化为 N 个退格键 + Unicode 注入（纯
`keyboard_span_strategy`），首写仍由打字语义覆盖选区。密码/只读/no-focus/own-app/
修饰键/UIPI/前台漂移安全门不变；类名仍不单独构成拒绝。

gate28b W3 字段缺口收口（Store Notepad）：W3 在 16:57–16:59 看到的旧拒绝文案
（`安全垂直切片目前只支持可核对的标准 Windows Edit 输入框（…InputSite…）`）**不可能**
由 gate28b 包（README Build HEAD=bbafd23，含 3 exe）对 InputSite 类发出——新分派下
InputSite+UIA Document/Value → uia 档、InputSite+无 UIA → keyboard-only 档，旧文案仅存于
native 分支（类须为 Edit）。同窗口期 gate26 旧实例（PID 314836）与 gate28b 实例（295660）
并存，而控制管道 `\\.\pipe\LocalDictation.Control.v1` 由**最老实例**持有：fixture 命令被旧
进程应答 ⇒ 旧文案。判定：包带新架构、拒绝来自旧实例；非产品分派缺陷。
复验口径：W3 跑矩阵前确认全系统 ld-* 单实例（本轮已 ZERO_INSTANCES）；日志新增
`diag corr fixture target: pid=… ` 行可辨应答实例。Store Notepad 形状已入纯回归测试
（InputSite+Document/Value→uia；InputSite+无 UIA→keyboard-only；InputSite+Pane 无 ValuePattern→
keyboard-only），类名单独永不构成拒绝。

gate28 目标能力分层（替代类白名单）：提交后端由 `ld_core::text_target::classify`
的 capability 判定——`native`（标准 Win32 Edit，保留快照/选区/EM_REPLACESEL 全验证）、
`uia`（UIA metadata 证明可写可读文本值）、`keyboard-only`（其他聚焦文本目标，键盘注入，
诊断标注未验证）。类名不再是硬门；硬拒绝仅：no-foreground / no-focus / own-app /
password / read-only。诊断行：`diag target tier: <tier> class=…` 与
`diag target refusal: reason=<code> class=…`。UIA 为直接 `windows` 0.62.2 COM
窄接口（GetFocusedElement/ControlType/IsPassword/ValuePattern），target-gated；
`uiautomation` 0.25.3 仅作发现原型、未加依赖。坐标/OCR 不作上屏后备。

gate27 拒绝诊断（只读证据）：`SafeEditTarget::open` 在类门拒绝时记一行
`diag focus state: focused_hwnd=… focused_pid=… focused_class=… foreground_hwnd=…
foreground_pid=… foreground_class=…`；focus 缺失记显式 0，不用 WindowFromPoint 猜；
不记窗口标题、文本或词条内容。用于区分「Edit 未获焦点的预期安全拒绝」与
「焦点查找/宿主控件缺陷」。

gate26 注入路径（apply）：纠错替换改用 **EM_REPLACESEL**（wParam=1 保留撤销），
经目标 Edit 自身消息队列直达，**不依赖前台**——纠错条或 overlay 持前台均不影响落点；
有界 SendMessageTimeout（75 ms）+ 替换后整篇读回核对（期望拼接由纯函数
`expected_replaced_document` 钉住），任何超时/UIPI/核对失败响亮报错且不写词库。
gate25 的 SetForegroundWindow+SendInput 路径已移除（前台锁在调用进程非前台时不稳定）。
日志语义：
`target_foreground` 比较的是目标顶层父窗与前台（不是 Edit 子 hwnd）；
`foreground_is_bar`/`foreground_is_other` 区分条持前台（正常）与 overlay 抢前台（异常）；
`diag corr replace: failed <固定文案>` 携带失败原因。Windows 复验点：
(a) 条持前台点 apply → 目标 Edit 内容改变、bar 正常关闭；
(b) overlay 抢前台时 apply → 恢复成功或明确报错；
(c) remember_only/cancel 不回归；(d) 普通热键上屏无回归。

| 动作 | 文档 | 个人词库（隔离目录） | 纠错条状态文案 |
| --- | --- | --- | --- |
| 应用并记住 | `不然是` 被替换为 `不认识`，选区外文字不变 | corrections 新增 `不然是→不认识` | 本次已改正，并记入个人词库 |
| 仅应用 | 同上替换 | 无新增 | 本次已改正；没有写入个人词库 |
| 仅记住 | 文档不变 | 新增 `不然是→不认识` | 已记入个人词库；未修改原文 |
| 取消 | 文档不变 | 无新增 | 窗口关闭 |

词库核对方式：设置窗词库页搜索 `不然是`，或只读查询隔离目录 `lexicon.sqlite3` 的
corrections 表；不要求 W3 使用 sqlite 命令行时以设置窗为准。

替换正确性附加检查：文档中选区外内容（「就是平凡的啊， 」「 记下来， frequently 平凡的」）
逐字不变；若选区核对失败应看到响亮错误文案「无法核对纠错选区，已停止替换」而不是静默半替换。
词库核对方式以设置窗搜索 `不然是` 为准。

## 5. 学习暂停分支（需构建含学习门控修正）

1. 设置窗关闭「启用个人学习」。
2. 再触发一次纠错条，点「应用并记住」：预期状态文案「本地学习已暂停，未写入个人词库」，
   文档仍被替换，corrections 无新增。
3. 点「仅记住」：同样文案，词库无新增。
4. 验收后把学习开关恢复为开，避免影响后续会话。

## 6. 备份/恢复（仅当无法使用隔离目录时）

1. 备份：复制 `LOCALAPPDATA\LocalDictation\settings.toml` 与
   `LOCALAPPDATA\LocalDictation\lexicon.sqlite3` 到 `%TEMP%\ld-gate20-backup\`。
2. 只新增 `不认识`（automatic `不然是`），不编辑、不删除任何
   既有词条；验收后在设置窗删除这两个新增词条。
3. 恢复：若删除后仍不放心，用备份文件整体覆盖回原位（覆盖前确认主进程未持锁）。

## 7. 通过标准

- 2.1 确定性入口完整走通第 4 节矩阵（gate23 起的通过主路径）；
- 日志出现 `diag correction bar: offered …` 且无音频/转写泄漏；
- 学习暂停分支文案正确（若构建含该修正）；
- 永久词库（或备份恢复后的词库）与验收前逐词条一致；
- 差异记录：4500 ms 自动消失缺失一项即可，不阻塞通过。