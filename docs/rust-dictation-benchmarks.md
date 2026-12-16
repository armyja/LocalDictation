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
