# 虚拟音频 / 物理麦克风 识别链路验收（B 通道代表目标预演）

生成背景：gate54 W3 专项终态后，W3 先补 Explorer / VS Code / 独立 Electron；本文供本轮后
选代表目标做 B 通道（真实听写链路）验收的最短步骤与预期基准。**两条路线的判定基准不同，
不得互抵。**

## 0. 共同前提

- 应用采集设备 = Windows **默认录音设备**（`cpal::default_input_device()`，
  `apps/ld-windows/src/audio.rs`），无设备选择 UI；路线切换靠改系统默认设备。
- 隔离 `LD_SETTINGS_DIR`（实例与 CLI 共用）；隐藏控制台运行 CLI（Terminal 抢焦点）。
- 基线语料：`D:\project\ld-test-assets\mac-verified-asr\` 0/1/2.wav（16 kHz mono PCM16，
  SHA 已逐一路核验）；期望转写以同目录 `MANIFEST.txt` 为准（下表抄录，冲突时以 MANIFEST 为准）。
- 每次会话结束判据：目标字段可见正文 == 期望转写；日志会话行音频时长非零；无 1460。
  空白/标点差异记为不匹配并原文记录，不静默接受。

## 1. 路线 V：虚拟音频（VB-CABLE，受控基准）

1. 系统默认**播放**设备 = `CABLE Input`；默认**录音**设备 = `CABLE Output`。
2. 启动实例并聚焦目标（建议 `ld-edit-harness.exe` 或 Notepad）。
3. CLI `start`；随后播放：`powershell -c "(New-Object System.Media.SoundPlayer 'D:\project\ld-test-assets\mac-verified-asr\0.wav').PlaySync()"`；播放结束后 CLI `stop`。
4. 判定：见第 3 节基准表。

路线 V 的价值：输入是确定波形，转写基准固定，可把「识别链路是否真经过 ASR」与「麦克风/
发音差异」解耦；VB-CABLE 不存在或默认设备切换失败时记阻塞，不降级为盲测。

## 2. 路线 M：物理麦克风（与路线 V 区分）

- 默认录音设备 = 物理麦克风；人念固定脚本（建议直接用 MANIFEST 期望转写原文念读）。
- 基准：**无固定转写**；判定改为：最终转写非空、目标字段可见插入、音频能量诊断非零、
  念读内容与转写语义一致（人工目检并截图）。
- 路线 M 证明真实拾音链路；路线 V 证明识别与上屏链路。二者都过才算 B 通道通过。

## 3. 预期基准表（抄录 MANIFEST，2026-12-09）

| 语料 | 时长 | 期望转写 |
|---|---|---|
| 0.wav | 10.053s | 昨天是 Monday， today is 礼拜二， the day after tomorrow 是星期三 |
| 1.wav | 5.1s | 这是第一种， 第二种叫呃与 always， always 什么意思啊 |
| 2.wav | 4.69s | 就是平凡的啊， 不认识记下来， frequently 频繁的 |

## 4. 证据分列与对照差异（gate54b 起强制）

路线 V 与路线 M 的证据**分列记录**，互不替代：

| 项 | 路线 V（受控音频） | 路线 M（物理麦克风） |
|---|---|---|
| 音频源 | 0/1/2.wav 经 CABLE Input | 人念固定脚本 |
| 人在场要求 | **不需要**（WAV 即受控源） | 需要 |
| 基准 | MANIFEST 期望转写（固定） | 无固定转写 |
| 记录内容 | 实际识别全文逐字 + 与基准的对照差异 | 实际识别全文 + 目检截图 |
| 差异处理 | 原文记录差异，不静默接受、不四舍五入 | 语义一致判定 + 截图 |

对照差异记法：`baseline=<MANIFEST 转写>` / `observed=<实际识别全文>` / `diff=<逐字差异或 none>`；
三者入日志旁证或验收记录，空白/标点差异同样记 diff。

## 5. 代表目标选择（本轮后）

- 先用路线 V 在**一个**已验证 A 通道目标（建议 Edge 离线页 textarea）跑通 B 链路；
- 再按 W3 排期补 Explorer / VS Code / 独立 Electron 的 A 通道正文；
- 路线 M 留待物理麦克风在场时做，不与路线 V 同轮混跑（避免默认设备误判）。