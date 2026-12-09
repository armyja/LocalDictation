# Debug 录音控制通道（`--test-recording-start` / `--test-recording-stop`）

> 状态：Mac 源码已实现并通过 fmt / 单测 / windows-msvc 交叉 check；待 D3 新隔离 **Debug** gate 构建与 Windows 测试，再由 W3 做唯一实例验收。gate12 已验收包不受影响（该包为 release/gate 构建，不含控制能力）。

## 目的

W3 不能可靠模拟物理按键的按住/松开。本通道提供一次性 CLI 客户端命令，向**唯一一个**已运行的 LocalDictation 主实例发送 `TriggerDown` / `TriggerUp`，进入与真实热键完全相同的主循环、状态机、采集、ASR、上屏路径，供 Debug E2E 使用。不走 `keybd_event` / `SendInput` 注入，不记录音频或转写内容。

## 命令与语义

| 命令 | 行为 |
| --- | --- |
| `ld-windows.exe --test-recording-start` | 向运行实例注入 `HotkeyEvent::TriggerDown`（开始会话） |
| `ld-windows.exe --test-recording-stop` | 向运行实例注入 `HotkeyEvent::TriggerUp`（结束会话，进入 Finalizing→上屏） |

- **仅 Debug 构建可用**：Release 构建打印「控制命令仅 Debug 构建可用；当前为 Release 构建」并以 1 退出；控制管道服务端与实例锁文件只在 `debug_assertions` 下编入主实例。
- **客户端迅速返回**：连接本地命名管道 → 发一行 `start\n` / `stop\n` → 读一行 `ok` / `err …` → 打印中文结果并退出；成功退出码 0，失败非零。
- **连接竞争**：客户端对管道连接做有界短重试（2 秒截止、间隔 50 毫秒），覆盖主实例管道服务端线程尚未创建管道的同类竞争；截止后仍打印「无法连接控制管道」并以 1 退出。服务端首次创建管道成功后向测试发 server-ready 握手（生产侧忽略）。
- **唯一实例选择**：主实例启动时在 `%LOCALAPPDATA%\LocalDictation\instances\` 写 `<pid>.lock`（进程退出即删除）。客户端枚举该目录、按进程存活过滤后分类：0 个 → 「未找到运行中的 LocalDictation 实例；请先启动主实例」；多于 1 个 → 「发现多个运行中的 LocalDictation 实例（pid …）；需要恰好一个」；均退出码 1。**不会另起第二个常驻听写实例**（客户端模式在模型加载、hook、托盘创建之前退出）。
- **本地 IPC**：命名管道 `\\.\pipe\LocalDictation.Control.v1`，无网络端口；同机同用户即可连接。
- **幂等/边界（复用热键机语义，非新造）**：重复 `start`（会话 Recording 或 Finalizing 期间）被 `HoldHotkeyMachine` 忽略；`stop` 无活动会话同样被忽略。客户端不会卡住，服务端也不会卡在 Finalizing（Finalizing 由识别 worker 的 finish 路径收敛）。
- **诊断**：服务端/客户端事件只打印状态行（如 `控制命令 start 已送达运行实例`）；调试日志沿用 `ld-windows-debug.log`，不含音频与转写内容。

## 实现位置

- 纯逻辑（Mac 可测）：`apps/ld-windows/src/control.rs` —— 协议行格式、flag 切分（首个 flag 生效，其余原样保留）、实例选择分类（陈旧锁先过滤）、锁文件 RAII、客户端退出码与消息。
- Windows IPC：`apps/ld-windows/src/control_ipc.rs`（`cfg(windows)`）—— 命名管道服务端（一连接一命令一回执）、客户端连接与存活进程检查（`OpenProcess` + `GetExitCodeProcess == 259`）、实例枚举。
- 主实例接线：`apps/ld-windows/src/main.rs` —— 客户端模式先于 `--open-settings`/模型/hook/托盘；Debug 下创建锁文件与管道服务端，`MouseHook::start_with` 额外返回控制 sender；听写键热重载后管道 sender 跟随更新。
- 事件通道：与鼠标 hook 共用 `SyncSender<HotkeyEvent>`，因此 CLI 触发与物理按键进入同一条主循环路径。

## Windows 测试用法（D3 / W3）

1. D3 以 **Debug** profile 构建 `ld-windows.exe`（gate12 的 release/gate 包不含控制能力）。
2. 启动主实例（正常托盘启动），等待其就绪。
3. 另开终端执行 `ld-windows.exe --test-recording-start`：应立即打印「控制命令 start 已送达运行实例」且退出码 0；主实例进入录音状态。
4. 执行 `ld-windows.exe --test-recording-stop`：打印送达消息、退出码 0；主实例完成 Finalizing 并上屏（若前台为标准 Edit）。
5. 唯一实例验收：主实例未启动时执行任一命令 → 退出码 1 且打印「未找到…」；人为再启动第二个主实例 → 退出码 1 且打印「发现多个…（pid …）」。
6. 重复 `start`、无会话 `stop` 应同样退出码 0（语义为忽略），进程不卡死。
7. Release 构建执行任一控制命令 → 打印「仅 Debug 构建可用」且退出码 1。

## Per-session WAV capture（gate17，opt-in，仅 Debug）

- 开关：常驻 Debug 实例启动前设置环境变量 `LD_CAPTURE_WAV=<新文件路径>`；未设置、空或全空格 = 关闭。Release 构建不启用（即使设置）。
- 捕获点：cpal 44.1 kHz stereo 经 `MonoResampler` 之后、引擎消费之前的 16 kHz mono PCM 序列；保持原始样本顺序，不归一化/降噪/截断。
- 文件语义：会话开始创建；**已存在则拒绝覆盖**（日志 `diag capture wav: refused path=…`）；会话结束（任何退出路径，含 Drop）补写头部并记录 `diag capture wav: closed samples=…`；写失败记 `diag capture wav: write error …` 并关闭捕获，会话继续。
- 日志只含路径/样本数/错误；**不含音频字节或转写**。
- 同会话安全诊断字段（`diag worker session start:` 行扩展）：`channels=`、`hotwords=`（传给引擎的 term 数，非文本）、`model_dir_name=`（模型目录名，非敏感 ID）。

### gate17 验收步骤（D3 / W3）

1. D3 同步源码后以 **Debug** 构建隔离目录，启动常驻实例时设置：`set LD_CAPTURE_WAV=%TEMP%\ld-gate17-0.wav`（或任意新路径；确认不存在）。
2. W3 在 VB-CABLE 上只跑 0.wav：CLI `start` → 说话/播放 → `stop`（或按住松开）。
3. 核对 Debug 日志：`diag capture wav: open path=…` → `diag worker session start: … channels=… hotwords=… model_dir_name=…` → `diag capture wav: closed samples=…`；samples 应 ≈ 会话时长×16000（含会话尾部 pending 剩余）。
4. 重复一次同路径 start/stop：第二次应记 `refused`（文件已存在），不覆盖。
5. 把该 WAV 连同 SHA-256 交回 Mac（W1）用同一 Rust 引擎重放，判定「礼拜二/礼八二」差异来源。
6. 清理：删除该临时 WAV（`del %TEMP%\ld-gate17-0.wav`）；它只存在于显式指定的路径，不进入常规目录。
