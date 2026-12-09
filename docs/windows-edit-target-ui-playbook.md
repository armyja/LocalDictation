# Windows 标准 Edit 听写测试手册（Windows UI Playbook）

> 来源：专家在 Windows 机器上的实测稿，收录取自 `D:\project\localdictation-rust-check\docs\windows-edit-target-ui-playbook.md`。
> 本文件只整理可复用步骤与如实结论；**结论边界见文末「范围与结论边界」**，不要超出它引用本文。

## 环境和测试靶

- Windows 11 Home China，build `26100.6584`。实测仅使用既有 gate9 包：
  `D:\project\localdictation-rust-check\target\gate9\debug\`，其中 `ld-windows.exe`
  的 SHA-256 应为 `89A794362FE2E096BF2C22383806F02B44544766DF80F6AB8A18CFE89DAFF577`；
  设置程序、DLL 与模型沿用同目录内容。
- W3 已确认：Microsoft Store 版 Notepad 的编辑控件为 `NotepadTextBox` / `RichEditD2DPT`，
  **没有标准 Win32 `Edit`**；从 `C:\Windows\System32\notepad.exe` 启动也会重定向到 Store 版，
  启动程序自身没有窗口。窗口列表中现有记事本窗口来自 `WindowsApps` 的 Store 包。
- 当前产品只支持可核对的标准 Win32 `Edit`。因此：
  - **预检靶（仅焦点/启动检查）**：`Win+R`「运行」对话框的「打开(O)」输入框——UIA 树显示其
    为 `Edit` 角色，可安全取消；但它**不是**已验证的听写端到端靶（见结论边界）。
  - **实际听写测试靶**：gate10 起使用本仓库 `apps/ld-edit-harness` 产出的
    `ld-edit-harness.exe`（主窗内含标准类 `EDIT` 的多行编辑框，启动即聚焦）。
    它是已知标准 Edit 的唯一实际听写验证靶：焦点放入其文本框后按住听写键，
    用 UI 状态、日志与截图验证会话启动与上屏。

## 操作和通过标准

1. **核对包和唯一实例。**
   用 `Get-FileHash -Algorithm SHA256` 核对 EXE。用任务管理器「详细信息」或只读
   `Get-Process -Name ld-windows,ld-settings,LocalDictation -ErrorAction SilentlyContinue | Select-Object Id,ProcessName,Path`
   核对身份。已有旧测试实例时，从其托盘菜单正常退出。无实例后，双击正确目录的
   `ld-windows.exe` 一次。通过标准：启动后只有一个主进程，路径指向当前 gate 目录；
   设置窗口可有独立的 `ld-settings` 进程。
2. **在 UI 中保存 F9。**
   左键任务栏右下角 `^` 展开溢出托盘，右键 LocalDictation 图标，单击「设置」→「通用」→
   听写键卡。点击绑键控件，按一次 `F9`，点击「保存」。通过标准：重新打开通用页仍显示
   `F9`，关闭设置后同一个 gate 主进程仍在。保存前记录原绑键；若临时改过，测试后通过
   同一 UI 恢复原值并复核。
3. **打开并聚焦原生靶。**
   按一次 `Win+R`，确认标题为「运行」。观察「打开(O)」输入框中的光标或选区；焦点不明确时
   直接单击文本区域，避开右侧下拉箭头。通过标准：当前焦点在文本框，辅助功能树中可见
   `ComboBox「打开(O)」` 下的 `Edit「打开(O)」`。可能显示既有命令历史项，保持原样。
   此步只验证焦点与 UIA 角色；**不提交命令**。
4. **短按住 F9（仅当靶为 `ld-edit-harness` 时才是听写验证）。**
   记录开始时间。保持该输入框在前台，用物理键盘按下并短暂按住 `F9`，观察 LocalDictation
   是否显示听写状态，随后松开。此步专测启动，可以保持安静，避免生成内容。
   通过标准：观察到听写启动反馈，并用同一时段的新增日志佐证。键盘工具须能独立派发按下、
   保持与松开；单次 `press_key` 不能验证持续按住。UI 与日志分别记录观察结果，缺证据记未验证。
   在「运行」对话框上执行本步只算启动预检，不算上屏验证。
5. **收尾。**
   若松开后仍在听写，使用 LocalDictation 托盘菜单的取消项（如可见）。用「运行」的「取消」
   按钮或 `Esc` 关闭对话框并确认窗口消失。全程禁止在「运行」中按 `Enter` 或点「确定」，
   也不点击「浏览」或选择历史命令；已有命令或听写文本即使出现在框内，也只取消关闭。
   恢复临时绑键后，通过托盘「退出」正常结束本轮启动的主进程，并确认退出。

## 证据和停止条件

- 每轮建议保存的截图（相对证据名，保存在专家测试工作区，不写入仓库）：
  `gate9-run-01-settings-f9.png`、`gate9-run-01-open.png`、`gate9-run-01-listening.png`；
  下一轮用 `02`。用窗口截图记录绑键状态和输入框焦点；如需录到浮层，截能同时显示浮层和
  目标的区域。证据文件保存在专家工作区，仓库只记相对名。
- gate 日志位于 `%LOCALAPPDATA%\LocalDictation\logs\ld-windows-debug.log`。操作前后记录文件
  大小和更新时间，只用本轮时间窗口内的新增记录判断结果；若无新增记录，写明无本轮日志。
- 停止条件：包身份、实例唯一性或焦点无法确认；普通退出被拒；UI 输入被拒或交付情况无法
  核对；无法可靠按住并松开 F9；出现执行命令的风险。立即停止并记录现场；至多两次重试，
  不使用 WMI、计划任务、提权、驱动安装或音频设备调整。

## 验收规则（长期，用户决定）

- 自动化托盘测试**只确认托盘图标/菜单可见**，不测试点击打开；托盘菜单的实际打开与点击
  由**用户手动验证**，避免在 Win11 CUA 中反复尝试。
- 菜单规格与 ID 映射等单元测试保留（`apps/ld-windows/src/tray_menu.rs`）。
- 不要求 W3 反复点托盘。
- 设置窗自动验收**优先走 `ld-windows.exe --open-settings`**（命令行入口，绕开托盘/原生
  `#32768` 菜单的 CUA 限制）；托盘「设置」路径仅作手动验证项。

## 实测记录（如实）

- 2026-12-09，Windows 机器。gate9 SHA-256 匹配；开始与结束时均无 `ld-windows`、
  `ld-settings` 或 `LocalDictation` 进程。
- 第 1 遍完成原生靶预检：首次快捷键调用因快照过期被拒而未发送；刷新目标后发送一次
  `Win+R`。Explorer 出现「运行」窗口，UIA 显示组合框下 `Edit`（ID `1001`），截图显示文本框
  获焦且原有历史文本被选中。用「取消」关闭，确认窗口消失；未提交任何命令。
  截图证据名 `gate9-run-01-open.png`（保存在专家工作区）。
- 该遍确认的事实仅为：Win+R 可打开、焦点可落在「打开(O)」输入框、UIA 角色为 `Edit`、
  可安全取消。**未独立读取原生窗口类名；没有启动 gate9 主进程做听写；没有保存或改动绑键；
  没有发送 F9；没有第 2 遍。**
- 历史日志存在，前后均为 `6026` 字节，最后写入 `2026-12-09 04:21:55 +08:00`；本轮无新增
  日志，也无听写启动截图。

## 范围与结论边界

本文实测只证明：

1. `Win+R`「运行」对话框可以打开，焦点可落在「打开(O)」输入框；
2. UIA 树中该输入框显示为 `Edit` 角色（ID `1001`）；
3. 可以用「取消」/`Esc` 安全退出，不提交命令。

本文**没有**证明：

1. 该输入框的原生 Win32 窗口类名是 `Edit`（只看了 UIA 角色，未读类名）；
2. 在「运行」对话框上按 F9 能启动听写会话（未发送 F9）；
3. 听写文本能上屏到任何目标（F9 端到端未验证）。

因此：Store 版 Notepad 无 `Edit` 子窗口、System32 Notepad 被重定向到 Store 的事实成立；
而「已知标准 Edit 的实际听写测试」必须用 gate10 的 `ld-edit-harness`（类 `EDIT` 子控件、
启动即聚焦）完成，「运行」对话框只作为焦点/启动预检靶。

## gate18：1460 输入目标超时的审查结论与有界传输重试

- **来源**：`win32::send_message` = `SendMessageTimeoutW(SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT, 75 ms)`；涉及消息类别 WM_SETTEXT / WM_GETTEXT / WM_GETTEXTLENGTH / EM_GETSEL / EM_SETSEL / EM_REPLACESEL。1460 = 75 ms 内目标线程未派发该消息。
- **旧缺口**：读回重试环只对「读到的内容不一致」重试（gate14）；传输错误经 `?` 直接上抛，单次 75 ms  miss 即 cancel 整个会话。gate13b/gate17 的 1460 均走此路径。
- **证据边界**：gate17 取消行只有一条 message，无法区分具体操作；故本轮不猜操作、不放宽 75 ms，改为加阶段诊断 + 有界传输重试。
- **修复**：`input.rs::snapshot_bounded`——全部 5 处快照调用点改为 300 ms / 30 ms 有界传输重试（`ld_core::readback::transport_verdict` 纯逻辑 + 测试）；到期仍失败则响亮报错「目标输入框在 300 ms 内未响应 Windows 消息：<原错误>」；不一致判定与 fail-loud 语义不变，真实挂死不被吞。
- **新诊断**（仅 Debug 日志）：`diag win32 message timeout: op=<消息名> code=<1460> elapsed_ms=… window_alive=… foreground=… target_thread_alive=…` 用于裁决「目标前台/线程仍存活」假设；`diag readback transport retry: <原错误>` 标记每次传输重试。
- **gate18 验收口径**：D3 隔离 Debug 构建（继续 `LD_CAPTURE_WAV`）；W3 只跑 0.wav；成功路径应无 cancel，或失败路径带 op 标签与存活字段；捕获 WAV 供音节比较。

## VS Code 隔离 profile 启动说明（gate53 排期）

1. 临时空白文件：`type nul > %TEMP%\ld-blank.txt`（不碰真实配置/工作区）。
2. 隔离 profile 启动：`code.exe --user-data-dir=%TEMP%\ld-vscode-profile --extensions-dir=%TEMP%\ld-vscode-ext --disable-workspace-trust --disable-telemetry %TEMP%\ld-blank.txt`。
3. 若 Release Notes 窗口抢占焦点：先关闭该窗口再点击编辑器区；以产品 `diag uia focus probe:` 与页内/界面可见状态确认真实焦点后再发输入。
4. VS Code 不重复计独立 Electron：Electron 通道需另外的独立 Electron 应用实例，VS Code 计入自身目标行。
5. harness 单行模式：`ld-edit-harness.exe --single-line`（默认多行保留），用于 legacy Notepad 类回归。

## 针对性启用真 editable 态（gate54b 短轮排期）

- **Explorer**：点面包屑只产生路径按钮（dry 仅见 Window 50032、无可读文本）。改用
  **Ctrl+L 或 Alt+D** 直接进入编辑地址栏态，再发 dry/insert；以 `diag uia focus probe:`
  出现 Edit/Document 控件与 automation_id 可读为准。
- **VS Code**：隔离 profile 启动后文件 Edit 报不可访问且 bounds 0（未开可访问性树）。
  按页面提示开 **screen reader optimized mode**（命令面板 `View: Toggle Screen Reader
  Accessibility Mode` 或首启提示按钮）后再验文件 Edit 焦点与正文。
- 独立 Electron：无现成实例时记阻塞，不为该目标新造宿主。

## B 通道扩代表取证经验（gate59，2026-12-09）

- **空白基线要核编辑器内存全文，不只看磁盘 0 字节**：新临时文件在磁盘上可以是 0 字节，但
  编辑器可能带入恢复状态或旧前缀（VS Code 隔离 profile 本轮即把识别全文追加到旧恢复前缀）。
  每目标用新临时文件开场，并在 start 前核控件内存全文确为空；核不到就不算空白基线通过。
- **每目标独立进程，`LD_CAPTURE_WAV` 必须在进程启动前设好**：路径用唯一且事先不存在的文件名，
  由调用方在启动进程前设置；运行中修改调用方 env 不改变已启动进程的环境。沿用已存在的
  capture 路径会导致本轮无 WAV 证据、轮次不可归属（VS Code 本轮据此只登记有条件落点证据）。

## VS Code 后续判定口径（gate59 补测，2026-12-09）

- 新 profile + 0 字节新文件已证明 `native-edit-context` 是文件编辑器；但 ValuePattern/
  TextPattern 均读回单个换行（len=1）、未开录，不能推定该换行是恢复内容，字面空串基线
  仍未独立确认。
- 后续沿用已有 gate，不再为严格空串反复开轮：以明确非空测试正文（文件内存全文已知）+
  核实光标位置 + 写入后精确全文判定落点。
