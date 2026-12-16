# Rust 离线听写评测

使用开发用 X-ASR 480 ms INT8 模型目录（含 BPE 及原配 `test_wavs/0.wav` 至 `3.wav`），设置 `LD_MODEL_DIR`。按项目说明使测试进程能找到与构建匹配的 sherpa-onnx 和 ONNX Runtime 动态库。在隔离的临时目录和配置目录运行，不设置 `LD_CAPTURE_WAV`。无需打开常驻程序、系统输入设备或网络服务。

## 按采集节奏回放 Windows 识别线程

```powershell
cargo test --locked --offline --target x86_64-pc-windows-msvc -p ld-windows --bin ld-windows stream_probe::paced_worker_replay -- --ignored --test-threads=1 --nocapture
```

默认每个 WAV 一次，环境变量 `LD_STREAM_ROUNDS` 可设为 1 至 10。一次进程内共用一个识别线程，`paced_ready_ms` 单列启动到 Ready。每次从模拟触发开始，按 16 kHz 的累计样本数，在每块末样本应到的绝对时刻发送，最后一包后立即请求 Finish。模拟接收端使用 StablePreview 处理回改，等待音频时约每 10 ms 刷新。测试不执行系统写入、窗口读取或麦克风采集。

`paced_sample` 每行一个 JSON 对象，只含阶段、计数和时间，无录音和转写。样本按 0、1、2、3 循环，单位 ms。

| 指标 | 边界 |
| --- | --- |
| trigger_to_first_packet / first_raw / preview | 模拟触发至工作线程取首包、首个非空识别、内存接收端首次预览写入。未出现则为 null |
| trigger_to_release / max_send_late | 模拟松键时点及发包最晚偏差。样本自带的前后静音保留 |
| release_to_worker / drain / tail_decode / format_final | 传递 Finish、排空队列、尾块和补零解码、最终格式化的分段时间 |
| release_to_formatted / received / sink | 从松键分别到格式化完、收到终态、内存接收端确认。二次写入没必要时仍可确认 |
| writes / final_writes / missed / late_partials | 接收端更新次数、最终补写、未交付、松键后丢弃的预览 |
| rewrites / max_removed_chars / max_write_gap | 模拟回改次数、最多移除的 Unicode 标量个数、两次更新间的最大间隔 |

`paced_summary` 按有效样本分别统计。不足 20 个列原值，从 20 个起报告最近秩 P50 和 P95。重复回放只增加时间观测数。异常、超时和队列溢出直接使测试失败，不能省掉失败轮次后只报告成功率。物理按键、麦克风、系统注入、控件读回与屏幕可见延迟需要另外验证。

入口及工作线程计时点仅在测试构建中存在。常规 `ld-replay` 仍按最快速度回放，其 `first_partial_audio_seconds` 表示已输入的音频进度。

## 松键后的工作量与终稿完整性

```powershell
cargo test --locked --offline --target x86_64-pc-windows-msvc -p ld-windows --bin ld-windows stream_probe::finish -- --include-ignored --test-threads=1 --nocapture
```

默认做一组 ABBA。设置 `LD_FINISH_BLOCKS=10` 可在两种负载下分别得到每种处理 20 次时间观测。计时用同一进程、同一识别器和同一段 2.wav，先做一次不计入结果的预热。每段结束逐次比较原始和格式化定稿、端点位置。A 是现有行为，B 仅在收到本会话 Finish 且处理完音频块后省略预览格式化和投递。候选仅存在于测试构建中。

- `queued=false` 按正常采集时钟回放，要求松键前收到非空预览。预算从模拟松键开始计算。
- `queued=true` 让识别线程停在会话打开处，排入所有采集包和 Finish 后放行，验证收到 Finish 时尚未消费音频。该组人为放大积压，不能估计日常发生率。两种负载分别比较 A 和 B。
- `finish_sample` 中 `eligible` 是工作线程收到 Finish 后仍可生成预览的次数，`preview_sent_after_finish` 是投递次数。`preview_work_us` 测这些预览的格式化和投递累计墙钟微秒，含计时开销。已在队列中的迟到预览另记在 `late_partials`。`finish_summary` 里的 `affected` 是至少有一次可省工作量的会话数。
- 独立的完整性测试用两段相同样例、中间静音和非整块尾音，在内存逐样本核对，计时组关闭复制。取消测试用一个大采集包让旧预览晚到，验证真实会话过滤条件及下一句。空终稿回退使用可控的模拟识别器。

比较松键到交付的配对差值和轮间波动。若自然负载无可省工作、收益不稳定或正确性退化，保留原行为。

### 2026-12-16 对照结果

Windows x64 测试构建，CPU 双线程，X-ASR 480 ms INT8，固定 2.wav。每种负载 10 组 ABBA，表内为模拟松键到内存接收端确认的毫秒数。

| 负载 | A / B 每组次数 | 有可省预览的次数 A / B | 预览投递数 A / B | P50 A / B | P95 A / B |
| --- | --- | --- | --- | --- | --- |
| 正常节奏 | 20 / 20 | 0 / 0 | 0 / 0 | 280.249 / 279.196 | 292.422 / 294.631 |
| 整段积压 | 20 / 20 | 20 / 20 | 160 / 0 | 701.679 / 692.012 | 717.214 / 709.528 |

80 次原始与格式化终稿均与预热基线一致，未送达为零。按 AB、BA 就近配对，正常节奏下候选仅 10/20 次更快，未触发省略逻辑。积压组少做 160 次预览，每句直接测得的相关工作平均约 1.16 ms。不能将交付耗时的全部差值归因于这部分工作。保留原生产行为。仅为同一样例重复回放，不代表常驻程序、实体按键和真实显示延迟。

## 固定解码的热词正反例

```powershell
cargo test --locked --offline --target x86_64-pc-windows-msvc -p ld-replay --bin ld-replay hotword_matrix -- --include-ignored --test-threads=1 --nocapture
```

工具按 `benchmarks/rust-port/inputs.json` 校验模型文件和四个原配 WAV 的 SHA-256。只用该清单校验输入，实际解码参数以 `hotword_config` 为准。共用一个 BPE、modified_beam_search 识别器，预热一次。每段音频按轮换次序比较空词表、参考词表、干扰词表。核对每路实际准备词数。只给原始 ASR 计分，不调用文本纠正或学习。

- `original` 沿用三个样例的五个目标词，干扰词含近音或近形词。`swapped` 在相同音频轮换其他样例的词表作干扰。`tail_noise` 在每段末尾添加 3 秒固定种子的合成噪声。三组共享同一批原始样例。
- `unlabeled` 为第 4 段，只看计时、是否非空和有无变化。`no_speech` 包含 1.5 秒静音和等长合成噪声，两种非空词表中的词均不该出现。`cross_endpoint` 重复第 3 段，中间插入 3 秒静音，必须观察到端点，两侧分别计目标命中。
- `hotword_case` 给出每路的准备词数、命中、端点、误插及解码毫秒。changed 表示与无词表结果全文不同。alphanumeric_changed 只比较字母、数字及汉字等 Unicode 字母数字字符，忽略 ASCII 大小写，仅作差异提示。`hotword_summary` 按组和处理方式汇总。召回用 hit / want，词项误插用 inserted_terms / negative_terms，误插句占比用 intrusion_cases / cases。new_terms 和 new_cases 仅计无词表结果中未出现的新增误插。分母为零的指标不适用。
- 英文忽略大小写并查词边界，中文按目标字串计，每个候选词在每例只算一次，重复样例的正例按端点分两次。负例是预先指定的干扰集合，缺少逐字人工转录。尾噪、拼接、词表替换和重复试验都不增加独立语料数。decode_ms 从首块输入至解码结束，不含词表准备、开流、模型加载、后处理和设备时间。

2026-12-16 的 Windows x64 测试构建中，原始三段的无词、参考、干扰三路均命中 5/5，指定误插各 0/5，平均解码各约 877、882、872 ms。静音与纯噪声三路均为空。重复跨段三路均命中 4/4，参考组与基线全文有差异，但忽略非字母数字字符及 ASCII 大小写后相同。这批样例无法证明提升或排除其他误插，维持默认权重。
