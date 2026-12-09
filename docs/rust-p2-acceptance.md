# P2 验收矩阵

> **2026-12-09 口径补充**：本矩阵为 P2 兼容性口径；「Windows 支持所有可编辑输入框的听写输入」P0 核心能力的代表矩阵与三通道证据（合成插入/真实 ASR/可验证纠错）见 `docs/rust-execution-plan.md` 第 6 节，两者分母不同、不可混用。
ust P2 Windows 验收矩阵

对应 [`rust-cpui-refactor.md`](rust-cpui-refactor.md) 第 4 节（P2：Windows 听写闭环，不带设置窗口）。本矩阵把 P2 拆成可逐项验收的条目，每项标明验证方式、通过标准与证据位置，共 6 组 30 条（音频采集 4、MOUSE5 侧键 6、ASR 会话 5、上屏焦点 8、托盘提示 5、离线依赖 2）。Python 行为以主干 `local_dictation/windows.py`、`win32.py`、`recording_indicator.py`、`tray.py` 为参照；P1 回放基线见第 3.3 节与 `benchmarks/rust-port/`。

## 状态图例

| 标记 | 含义 |
|---|---|
| ✅ 已完成 | 已有通过的自动化验证，证据见「证据」列 |
| ◐ 部分通过 | 部分证据成立（如 CLI 驱动通过、物理外设未验），不得整体标完成 |
| ⬜ 未开始 | Rust 侧尚未实现或未验证，不得视为通过 |
| 验证方式 | **单测** = 纯逻辑可自动断言；**集成测** = 需 Rust 程序在 Windows 上自动运行；**人工** = 需人在 Windows 真机操作；**真机** = 需真实音频设备/外设 |

注意：状态机单测通过只证明纯逻辑语义，不证明钩子、音频或注入在 Windows 上工作；两者不得互相顶替。

> **2026-12-09 gate18 状态更新（supersedes 上面两个 2026-12-08 块中仍生效的部分）**：
> ① **2026-12-08 的「托盘图标初始化阻塞」已被实况推翻**：gate16/17/18 的 Debug 常驻实例完整运行（会话启动→采集→识别→上屏→会话结束），进程不再在 `CreateIconFromResourceEx` 处退出；该阻塞标记为**已解除（superseded）**，根因记录保留于历史行。
> ② **gate18 Debug Windows 门禁 374 passed / 0 failed / 2 ignored**；W3 以 CLI（`--test-recording-start/stop`）+ VB-CABLE + 标准 Edit 测试靶完成 0/1/2.wav 三个完整会话，均正常 session end，1460 未复现（gate18 有界传输重试包）。
> ③ 样本 0/1 实际输出与源 WAV Mac 参考一致；样本 2 的两处词差异在 Mac 用同一 Windows post-resampler 捕获 WAV、同一 Rust 引擎 no-hotword 重放复现 ⇒ 记为**输入波形/ASR 差异**，不指向产品代码。
> ④ **CLI TriggerDown 不等同物理热键验收**：物理 MOUSE5/物理麦克风/交互桌面其余矩阵项仍待 W3/用户手验。
> ⑤ 进度双口径见 [`rust-execution-plan.md`](rust-execution-plan.md) 第 4 节 2026-12-09 快照：实现节点完成率与 Windows 真机/交互验收率分开统计，范围各不相同。

## 1. 音频采集

| 条目 | 验证方式 | 通过标准 | 证据 | 状态 |
|---|---|---|---|---|
| 默认设备 16 kHz 单声道 PCM16 采集 | 集成测 + 真机 | 与 Python 基线同配置：16 kHz、mono、PCM_S16LE、1280 B/40 ms 块进识别器 | 2026-12-08 音频 smoke 95520 帧；gate18 三个活体会话经 cpal 44.1 kHz stereo → `MonoResampler` → 16 kHz mono 完整采集（捕获样本数=会话时长×16000） | ◐（集成活体；真机耳验待） |
| 48 kHz 双声道转换 | 单测（合成回调缓冲）+ 真机 | 48 kHz stereo 输入经重采样/下混后恰为 16 kHz mono，无溢出、无可闻断裂；采样点数与时长比精确 | `audio.rs` `MonoResampler` 单测含 44.1 kHz stereo 平均下混与 gate16 上采样回环测试（48k 变体补测见 2026-12-09 节点行） | ◐（单测 44.1k；48k 与真机待） |
| 设备拔插 / 拔麦 | 真机 | 录音中拔出默认设备：有界缓冲溢出时显式取消或报错并回 Idle，不静默丢音、不崩溃；插入新设备后下一次按住可恢复 | — | ⬜ |
| 回调不阻塞 UI | 集成测 | 设备回调只写有界缓冲；缓冲满时计数溢出并触发取消/错误路径，UI 线程不等待音频 | `slow_consumer_overflows_loudly_and_fast_consumer_drops_nothing`（容量 240 有界、溢出响亮、快消费零丢失） | ✅（合成流量） |

## 2. 侧键 MOUSE5

| 条目 | 验证方式 | 通过标准 | 证据 | 状态 |
|---|---|---|---|---|
| 重复 down（录音中再按） | 单测 | Recording 期间再 TriggerDown 不重复启动（返回 None） | `crates/ld-core/src/hotkey.rs` 单测 `idle_down_starts_a_session_and_up_finishes_it` 等 | ✅（纯逻辑） |
| release-before-down / 漏 up | 单测 | Idle 的 Up 无动作；Finalizing 的第二次 Up 无动作 | hotkey.rs `release_before_down_has_no_effect`、`down_during_finalizing_is_ignored_until_completion` | ✅（纯逻辑） |
| 长按 | 单测 + 人工 | 长按不产生第二个会话；松手后恰好一次 Finish | hotkey.rs 重复 down 测试 + 真机浏览器长按无异常 | ⬜（真机部分） |
| 浏览器后退拦截 | 人工（真机） | MOUSE5 被低级钩子拦截，Chrome/Edge 中不触发后退；其他鼠标键不受影响 | 2026-12-08 交互桌面：`installed_mouse_hook_intercepts_native_mouse5_down_and_up` 通过——WH_MOUSE_LL 收到并拦截 SendInput MOUSE5 down/up（exit 0）；Chrome/Edge 实际导航行为仍未验 | ✅（hook 拦截，交互桌面）/ ⬜（浏览器导航） |
| 退出清理 | 集成测 + 人工 | 退出后 `UnhookWindowsHookEx` 生效：任务管理器杀进程外无残留钩子；再次启动可立即用侧键 | — | ⬜ |
| 会话 id 语义（非零、单调、耗尽不回绕） | 单测 | id 从 1 单调递增；u64::MAX 发出后永不再发、不回绕 0、不复用 | hotkey.rs `session_ids_*` 三项测试 | ✅（纯逻辑） |

## 3. ASR 会话生命周期

| 条目 | 验证方式 | 通过标准 | 证据 | 状态 |
|---|---|---|---|---|
| partial 事件序列 | 集成测（对照 P1 JSONL） | Windows 真机运行的 partial 序列与 P1 基线逐事件一致（chunk_index、文本、audio_time_s） | P1 已有 4 WAV 基线；真机运行待记录 | ⬜ |
| final 文本 | 集成测 | 松手定稿文本与 Python 同输入一致；P1 四条 WAV 已在 Windows 复核 | `benchmarks/rust-port/rust-windows-1.13.8-*.json`（回放路径，非实时路径） | ⬜（实时路径） |
| cancel（录音中/定稿中取消） | 单测 + 集成测 | 取消后回 Idle、带当前 session id；取消后不补写旧文本 | hotkey.rs `cancel_*` 测试（纯逻辑）；真机取消后目标框无残留文本待验证 | ⬜（集成部分） |
| 迟到会话 / 过期完成事件 | 单测 + 集成测 | 只有匹配当前 Finalizing id 的 Finalized 才释放回 Idle；迟到旧 id 忽略；定稿期间新 Down 被忽略 | hotkey.rs `stale_finalized_ids_are_ignored`、`cancel_during_finalizing_releases_and_late_completion_is_ignored`（纯逻辑） | ✅（纯逻辑） |
| 实时链路（麦克风→识别→上屏）整体 | 人工（真机） | 只启动 Rust 程序即可完成「按住 → 实时上屏 → 松手定稿」，零误上屏 | gate18：CLI 驱动 + VB-CABLE + 标准 Edit 三个完整会话 session end（0/1/2.wav）；物理按住松开/物理麦克风未验 | ◐（CLI 驱动活体；物理键/麦待） |

## 4. 上屏、焦点与输入目标

| 条目 | 验证方式 | 通过标准 | 证据 | 状态 |
|---|---|---|---|---|
| 焦点切换停注入 | 集成测 + 人工 | 焦点离开目标（Alt-Tab、点别处）后停止注入；恢复焦点不续写过期 partial | — | ⬜ |
| 同一窗口切输入框 | 人工 | 在浏览器地址栏/正文间切换时按会话+目标核对，不把文本写进前一个框；不能只看前台 HWND | — | ⬜ |
| 用户编辑检测 | 人工 | 用户在录音期间手工输入时停止注入（EditWatch 语义），不删掉用户已输入的字 | — | ⬜ |
| 中文 IME 组合输入 | 人工（真机） | 拼音候选窗打开/组合期间不误注入、不打断组合；定稿在组合结束后进行 | — | ⬜ |
| 选区 | 自动集成测 + 人工 | 目标框有选中文本时，定稿行为与 Python 基线一致（替换/追加规则不回归） | 标准 Edit 初始选区自动集成测试通过（2026-12-08）；gate18 活体会话含标准 Edit 上屏与读回校验；人工选区替换仍待 | ◐（自动+活体；人工待验） |
| 中文与代理对 | 单测 + 人工 | emoji/生僻字等代理对字符上屏完整，无半字符 | — | ⬜ |
| 高权限窗口 UIPI | 人工（真机） | 对管理员权限窗口：不声称 SendInput 绕过 UIPI；注入失败经完整性级别检测给出明确状态，不静默丢字 | — | ⬜ |
| 密码框 | 人工 | 与 Python `PasswordControl` 行为一致：已知限制有提示，不崩溃 | — | ⬜ |

## 5. 托盘与录音提示

> **2026-12-08 阻塞说明（修正版）**：LocalDictation 图标资源序列化存在高置信候选错误，等待 W2 修复和 Windows HICON smoke；系统根因未证实。Rust app 在 tray 初始化前因 `CreateIconFromResourceEx` error 0 退出，`Shell_NotifyIconW` 未执行；候选缺陷：Python `tray_visual.py` BITMAPINFOHEADER `<IIIHHIIIIII>` = 40 bytes，Rust `create_mic_icon` 11 项全写 u32 生成 44-byte header（planes/bitcount 宽度错误）。C probe 1813 不证明系统级故障（NULL module 搜当前测试 EXE 缺资源时 1813 是正常结果）；DIB/CreateIconIndirect 可用不构成反证；GameViewer 虚拟显示因果未验证（A/B 需 UAC，用户取消）。app 仍在图标初始化处阻塞；待 W2 修复 + HICON smoke 后重测；不更改虚拟显示设置、不注销、不重启。

| 条目 | 验证方式 | 通过标准 | 证据 | 状态 |
|---|---|---|---|---|
| 状态机 Idle→Recording→Finalizing→Idle | 单测 + 集成测 | 任何阶段可 Cancel；取消后回 Idle 不补写旧文本（状态语义已有单测；托盘呈现待验证） | hotkey.rs 全套（纯逻辑）；gate18 会话取消/结束路径入日志且无补写旧文本 | ◐（单测+活体日志；托盘呈现人工待验） |
| 提示不抢焦点 | 人工 | 录音提示出现/消失不改变前台窗口与键盘焦点 | — | ⬜ |
| Explorer 重启 | 人工 | `taskkill /f /im explorer.exe` 后托盘图标消失可重建，菜单可用 | — | ⬜ |
| 多屏与高 DPI | 人工 | 100%/150%/200% DPI 与多屏间移动时图标、菜单、提示位置与缩放正确 | — | ⬜ |
| 统一颜色与透明度 | 人工 | 录音提示颜色/不透明度与设置一致（对应 Python `recording_indicator_opacity` 0.30–1.00 语义），跨深浅色背景可读 | — | ⬜ |

## 6. 离线与依赖

| 条目 | 验证方式 | 通过标准 | 证据 | 状态 |
|---|---|---|---|---|
| 无网依赖 | 集成测 + 人工 | 断网（拔网线/飞行模式）后完整听写闭环正常；运行期无 DNS/HTTP 调用；模型与词库全部本地 | 默认路径无 HTTP 客户端（可注入缝不默认启用）；模型/词库本地；gate18 会话未涉网 | ◐（代码+活体；显式断网待） |
| 模型目录缺失 | 集成测 | 启动时给出明确错误，不崩溃、不半初始化 | `model_path::resolve_model_dir` 无模型错误消息单测（10 项含该例） | ✅（单测） |

## 当前已完成项汇总

仅以下纯状态机单测视为已完成验收（`crates/ld-core/src/hotkey.rs`，`cargo test -p ld-core` 38 项通过，2026-12-08）：

1. 重复 Down 不重复启动；Idle Up 无动作；短按完整周期
2. release-before-down 惰性
3. 录音中/定稿中 Cancel 回 Idle 并带当前 session id
4. 定稿期间再次按下被忽略，直至匹配的 Finalized 到达
5. 过期/错误 id 的 Finalized 忽略；取消后迟到完成事件忽略
6. session id 非零、单调、u64::MAX 耗尽后不回绕不复用

**2026-12-09 汇总（gate18 后，30 条口径）**：✅ 6 条（纯状态机/纯逻辑 4：重复 down、release-before-down、会话 id、迟到会话；新增 2：回调不阻塞 UI、模型目录缺失）；◐ 7 条（音频采集集成活体、44.1k 转换单测、浏览器后退拦截=hook 级✅/导航级⬜、实时链路 CLI 活体、选区自动+活体、状态机活体日志、无网依赖代码+活体）；⬜ 17 条待真机/交互/人工。统计范围与本矩阵 30 条一一对应；进度双口径见执行计划第 4 节。在拿到真机证据前不得在发布说明中声称对应能力已验收。
