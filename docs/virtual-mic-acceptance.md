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

**gate59 路线 V 实测（2026-12-09，空白 Edge textarea）**：
`baseline=昨天是 Monday， today is 礼拜二， the day after tomorrow 是星期三`；
`observed=昨天是 monday, today is 礼拜二， the day after to morrow 是星期三。`；
`diff=Monday→monday（大小写）; Monday 后，→,（标点）; tomorrow→to morrow（拆词）`。
15 条 partial 零外写，final 经同元素+同全文+同位置证明后一次写入恰好一份 observed 全文；
证据 `%TEMP%\g59-round-seg.txt`、`g59-mid-target/textarea-after.png`，capture SHA-256
`404B5BF9F5120E1A3707493B2A4E91A79A7FFAF0B0D0E3217412456935B77034`，零实例。
路线 M（物理麦克风）未测；与 MANIFEST 的大小写/标点/拆词差异按上行 diff 单列，不计写入缺陷。
短轮（执行计划 §6.18）：同窗换另一空白字段后 `Refuse same_element=false` 零写入，安全通过；
已有正文场景中点无可信 caret 证据、未测，待可见 DOM 选区偏移夹具补测。
中点终态（执行计划 §6.19）：DOM `sel=5..5` 在 start／stop 前均证实，final 恰一份插入
「前缀AAA|后缀BBB」之间（`sel=59..59`、`len=64`），代表场景至此关闭；本轮无独立录音落盘，
不引用旧捕获；不扩为所有浏览器或物理录音通过。
**gate59 B-V 扩代表（2026-12-09）**：Store Notepad 新空白标签控件起始／途中均为空，
`Allow` 同元素，一份完整 final 落在可见正确位置；
`baseline=昨天是 Monday， today is 礼拜二， the day after tomorrow 是星期三`，
`observed=昨天是 monday， today is 礼八二， the day after tomorrow 是星期三。`，
`diff=Monday→monday（大小写）; 句末。（标点）; 礼拜二→礼八二（识别错词，非表层格式）`。
证据 `%TEMP%\g59np-round-seg.txt`、`g59np-before/after.png`，`g59np-capture.wav` SHA-256
`74DB928E544D9111B98F03282160BFA18512E4F5868FFC430429B8F9E9960563`。
VS Code 隔离 profile 仅登记有条件编辑区落点证据（真空白未独立确认、无本轮 WAV），不算空白基线通过。
补测（执行计划 §6.21）：新 profile+0 字节新文件已证 `native-edit-context` 为文件编辑器，但
ValuePattern/TextPattern 均读回单个换行 len=1 未开录，不推定恢复内容；后续沿用已有 gate 以
明确非空正文+核实光标位置+精确全文判定。独立 Electron 无安全样本。

## 5. 按应用/进程采录设备隔离评估（2026-12-09，不构建）

- 现状：`apps/ld-windows/src/audio.rs` 仅 `cpal::default_host().default_input_device()`，
  无按应用/进程选择；改设备即改全局默认路由。
- 候选 A（最小、进程内）：env 设备名覆盖（如 `LD_CAPTURE_DEVICE=<name>`），启动时按名
  在 `host.devices()` 中选取，找不到响亮报错；只影响本进程，不动全局默认。**待排期构建**。
- 候选 B：Windows 11 按应用输入设置——系统级每应用路由，影响同名应用其它实例与未来实例，
  且属全局设置面改动；本轮避免。
- 候选 C：测试窗期间把全局默认切到 CABLE 再切回——全局路由改动，本轮避免（Lead 指令）。
- 结论：评估期无现成隔离；W3 下一轮只读核 VB-CABLE 实际默认输入/输出，不匹配不改全局。

## 6. gate65 最后一轮受控听写（2026-12-10）

- **VS Code 编辑区末尾插入通过。** 隔离编辑器内存原文 `BEFORE|AFTER`，状态栏 `Ln 1, Col 13`
  证实光标在末尾。录音期间正文未变，停止后得到一份定稿，原文保留。中点未测。
  转写为「昨天是 monday， today is 礼拜二， the day after tomorrow 是星期三。」，
  与基线的差异为 Monday 大小写和句末标点。独立录音 `%TEMP%/g65vs-capture.wav`，
  SHA-256 `4F0E3CE01B20090ABC88B36B1927C94FAE1FEB207129FDEC96F5C7FF81FDE8AA`。
  正文和日志证据为 `g65vs-after.png`、`g65vs-round-seg.txt`。
- **标准多行 Edit 未通过。** 初始文档不可读，录音中没有上屏，定稿被安全拒绝。进程指向
  已存在的捕获路径，因此没有独立 WAV。证据为 `g65hn-after.png`、`g65hn-round-seg.txt`。
- 路线 M 物理麦克风仍待验。
