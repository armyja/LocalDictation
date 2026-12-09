# 纠错条（correction bar）W3 交互验收步骤（gate19+）

适用构建：当前 worktree 的 Debug 源码（含 `7cb401b` 纠错条接线、`04cbfe1` 学习门控/
touch 接线及其后的「学习暂停时 remember 响亮报错」修正）。本文只描述 W3 在交互桌面
上的可重复验收步骤；不改动产品代码，不改用户永久词库。

## 0. 前提与隔离（推荐路径，永久词库零触碰）

1. 清理旧实例：任务管理器结束所有 `ld-windows.exe`/`ld-settings.exe`，只留一个待测实例。
2. 设置隔离目录：`LD_SETTINGS_DIR=%TEMP%\ld-gate20-corr`。
   `ld-windows` 与 `ld-settings` 都经 `default_settings_path()` 读该变量，因此本次会话的
   `settings.toml` 与 `lexicon.sqlite3` 都落在隔离目录内；`LOCALAPPDATA\LocalDictation`
   下的永久词库完全不被读写。
3. 启动待测 `ld-windows.exe`（Debug），确认单实例、托盘图标可见。
4. 播放源：`models\sherpa-onnx-x-asr-…-2026-06-05\test_wavs\0.wav`（VB-CABLE 回环，与
   gate18 相同方式）。隔离目录 hotwords 为空 ⇒ 引擎无热词偏置，Windows ASR 预期与 Mac
   no-hotword 重放一致，输出含「礼八二」。

## 1. 播种临时词库（只在隔离目录内）

1. 用同隔离目录打开设置窗：`ld-settings.exe --settings %TEMP%\ld-gate20-corr\settings.toml`。
2. 「个人词库」页确认「启用个人学习」为开（保存编辑与 remember 都受该门控）。
3. 新增词条 `礼拜二`；点其「编辑」，在「整句替换变体（automatic）」框输入 `礼八二`，保存。
   目的：让 `礼八二` 进入 alias_candidates，使 `find_post_final_suggestion` 的 known_pair
   条件不依赖声学分数，候选可稳定召回 `礼拜二`。
4. 关闭设置窗（不影响主进程会话）。

## 2. 触发纠错条（主触发）

1. 播放 `0.wav` 一次完整会话（按住/CLI TriggerDown 均可；本步骤只验证纠错条，不验证
   物理热键）。定稿上屏后，预期弹出标题为「刚才的听写」的纠错条窗口：
   - 「原词」框预填 `礼八二`；
   - 候选按钮含 `礼拜二`；
   - 按钮：应用并记住 / 仅应用 / 仅记住 / 取消。
2. 日志核对（`%LOCALAPPDATA%\LocalDictation\logs\ld-windows-debug.log`）：
   应有 `diag correction bar: offered wrong_len=3 candidates=1`（只记长度与候选数，
   无音频与转写内容）。
3. 已知首发差异（照实记录，不算失败）：Python 纠错条 4500 ms 自动消失；Rust 首版纠错条
   保持打开直到用户操作或关窗。W3 在验收记录里注明该差异即可。

## 3. 备用触发（主触发未弹出时按序尝试）

- 备用 A：同隔离目录播种词条 `平凡`，编辑卡 automatic 填 `平凡的`；播放
  `test_wavs\2.wav`（gate18 会话 2 的 Windows 实测输出含「平凡的」）。预期 wrong=`平凡的`、
  候选 `平凡`。
- 备用 B：主触发弹出过但候选为空 ⇒ 记录 `diag correction bar` 行与设置窗词库页截图后停止，
  交回 W1 判定召回链（不盲改码）。

## 4. 四种动作的验证矩阵（每种动作各跑一次完整会话）

| 动作 | 文档 | 个人词库（隔离目录） | 纠错条状态文案 |
| --- | --- | --- | --- |
| 应用并记住 | `礼八二` 被替换为 `礼拜二`，选区外文字不变 | corrections 新增 `礼八二→礼拜二` | 本次已改正，并记入个人词库 |
| 仅应用 | 同上替换 | 无新增 | 本次已改正；没有写入个人词库 |
| 仅记住 | 文档不变 | 新增 `礼八二→礼拜二` | 已记入个人词库；未修改原文 |
| 取消 | 文档不变 | 无新增 | 窗口关闭 |

词库核对方式：设置窗词库页搜索 `礼八二`，或只读查询隔离目录 `lexicon.sqlite3` 的
corrections 表；不要求 W3 使用 sqlite 命令行时以设置窗为准。

替换正确性附加检查：文档中选区外内容（如「昨天是 Monday， today is 」「， the day after
tomorrow 是星期三」）逐字不变；若选区核对失败应看到响亮错误文案「无法核对纠错选区，已停止
替换」而不是静默半替换。

## 5. 学习暂停分支（需构建含学习门控修正）

1. 设置窗关闭「启用个人学习」。
2. 再触发一次纠错条，点「应用并记住」：预期状态文案「本地学习已暂停，未写入个人词库」，
   文档仍被替换，corrections 无新增。
3. 点「仅记住」：同样文案，词库无新增。
4. 验收后把学习开关恢复为开，避免影响后续会话。

## 6. 备份/恢复（仅当无法使用隔离目录时）

1. 备份：复制 `LOCALAPPDATA\LocalDictation\settings.toml` 与
   `LOCALAPPDATA\LocalDictation\lexicon.sqlite3` 到 `%TEMP%\ld-gate20-backup\`。
2. 只新增 `礼拜二`（automatic `礼八二`）或 `平凡`（automatic `平凡的`），不编辑、不删除任何
   既有词条；验收后在设置窗删除这两个新增词条。
3. 恢复：若删除后仍不放心，用备份文件整体覆盖回原位（覆盖前确认主进程未持锁）。

## 7. 通过标准

- 主触发或备用触发至少一条完整走通第 4 节矩阵；
- 日志出现 `diag correction bar: offered …` 且无音频/转写泄漏；
- 学习暂停分支文案正确（若构建含该修正）；
- 永久词库（或备份恢复后的词库）与验收前逐词条一致；
- 差异记录：4500 ms 自动消失缺失一项即可，不阻塞通过。