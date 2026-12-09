# gate19 纠错条验收脚本说明（D3/W3 执行用）

快照点：canonical HEAD `14baf71`（含 `c2f6c92` 学习暂停响亮报错修正与
`docs/correction-bar-acceptance.md`）。本说明给出 gate19 纠错条验收的可重复命令序列；
交互点击（设置窗播种、纠错条按钮）仍由 W3 手动完成，脚本只负责环境、日志核对与拆除。
若 gate19 target 已占用改用 gate19b，命令中的目录名同步替换。

## 1. 环境准备（D3 或 W3，SSH/本地均可）

```powershell
# 隔离目录：settings.toml 与 lexicon.sqlite3 全部落在这里，永久词库零触碰
$corr = "$env:TEMP\ld-gate19-corr"
Remove-Item -Recurse -Force $corr -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Path $corr | Out-Null

# 清理旧实例，只留待测实例（任务管理器或下列命令）
Get-Process ld-windows, ld-settings -ErrorAction SilentlyContinue |
  Select-Object Id, ProcessName, StartTime
```

## 2. 启动待测实例（W3，交互桌面）

```powershell
$env:LD_SETTINGS_DIR = "$env:TEMP\ld-gate19-corr"
Start-Process -FilePath "D:\project\localdictation-rust-check\target\debug\ld-windows.exe"
```

确认：单实例、托盘图标可见（自动化只验可见；点击用户手验）。

## 3. 播种临时词库（W3 手动，设置窗）

```powershell
$env:LD_SETTINGS_DIR = "$env:TEMP\ld-gate19-corr"
Start-Process -FilePath "D:\project\localdictation-rust-check\target\debug\ld-settings.exe" `
  -ArgumentList "--settings", "$env:TEMP\ld-gate19-corr\settings.toml"
```

手动步骤（见 `docs/correction-bar-acceptance.md` 第 1 节）：开「启用个人学习」→
新增词条 `不认识` → 编辑 → automatic 填 `不然是` → 保存 → 关设置窗。

## 4. 触发会话（W3）

播放方式与 gate18 相同（VB-CABLE 回环）：源
`models\sherpa-onnx-x-asr-…-2026-06-05\test_wavs\2.wav` 一次完整会话
（主触发夹具 = `不然是`→`不认识`，见验收文档第 2 节核算表）。
主触发未弹出时按验收文档第 3 节备用触发与阻塞声明执行。

## 5. 日志核对（脚本化部分）

```powershell
$log = "$env:LOCALAPPDATA\LocalDictation\logs\ld-windows-debug.log"
Select-String -Path $log -Pattern "diag correction bar|diag hotword touch|diag session end" |
  Select-Object -Last 12 | ForEach-Object { $_.Line }
```

预期（顺序不敏感，内容按实际会话裁剪）：

- `diag correction bar: offered wrong_len=3 candidates=1`（主触发；只记长度与候选数）；
- 会话正常结束行 `diag session end <id>`；
- 不得出现音频字节、转写全文或凭据。

## 6. 四动作与学习暂停分支（W3 手动，矩阵见验收文档第 4/5 节）

每种动作各跑一次完整会话；记录文档替换、隔离词库变化、纠错条状态文案三项。
学习暂停分支需确认构建含 `c2f6c92`：关「启用个人学习」后点「应用并记住」应回
「本地学习已暂停，未写入个人词库」且词库无新增。

## 7. 拆除与恢复核对

```powershell
Get-Process ld-windows, ld-settings -ErrorAction SilentlyContinue | Stop-Process
Remove-Item -Recurse -Force "$env:TEMP\ld-gate19-corr"
# 永久词库零触碰核对：验收前后对比（应逐词条一致）
Get-Item "$env:LOCALAPPDATA\LocalDictation\lexicon.sqlite3" |
  Select-Object FullName, Length, LastWriteTime
```

若本次未能使用隔离目录（例外路径），按验收文档第 6 节备份/恢复执行。

## 8. 通过标准（与验收文档第 7 节一致）

- 主触发或备用触发至少一条完整走通四动作矩阵；
- 日志出现 `diag correction bar: offered …` 且无音频/转写泄漏；
- 学习暂停分支文案正确（构建含 c2f6c92 时）；
- 永久词库与验收前逐词条一致；
- 4500 ms 自动消失缺失为首发已知差异，照实记录、不阻塞通过。