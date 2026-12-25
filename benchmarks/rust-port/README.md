# Rust 重写 P1 回放基线

[`inputs.json`](inputs.json) 固定了模型与四条上游 WAV 的 SHA-256、音频格式和 Python 解码配置。模型与音频留在本地/外置盘，不进入 Git。

## Windows x64 基线

[`python-windows-3.12-sherpa-1.13.8.json`](python-windows-3.12-sherpa-1.13.8.json) 是 Rust 验收平台的 Python 对照：Python 3.12.10 x64、Sherpa-ONNX 1.13.8、NumPy 2.5.3。`eval_replay.py --strict` 通过；18 条已学习候选 Top-5 为 1.0，17 条负例/格式用例误替换为 0、格式退化为 0。四条 WAV 的 `RTF p50 = 0.089`、`decode p95 = 979.2 ms`、峰值工作集约 `401.6 MB`。

Windows 的峰值内存由 `PROCESS_MEMORY_COUNTERS_EX.PeakWorkingSetSize` 采集。该数值是当前进程峰值工作集，不代表私有字节或整机内存。

## Rust 与 Python 逐事件比较归档（Windows，sherpa-onnx 1.13.8）

以下三份文件是 `scripts/compare_rust_port.py`（默认脱敏，未加 `--include-text`）对 Rust P1 `ld-replay` 与 Python 参照的同一次 Windows x64 运行生成的比较报告：同一台机器、同样四条 WAV（SHA-256 与 `inputs.json` 一致）、2 线程、同一模型，Python 侧为 3.12.10 + sherpa-onnx 1.13.8，Rust 侧为 sherpa-onnx 1.13.8 + onnxruntime 1.28.2（见各 JSON 的 `rust_runtime` / `python_runtime` 块）。

| 文件 | 热词配置 |
|---|---|
| `rust-windows-1.13.8-raw.json` | 无热词（greedy_search 基线） |
| `rust-windows-1.13.8-hotwords-en.json` | Monday / OpenCode / Redis，modified_beam_search、max_active_paths=4、score 1.5 |
| `rust-windows-1.13.8-hotwords-cjk.json` | 豆包 / 赵松源 / 蒸馏，配置同上 |

三组各自 9 项 `checks` 全部通过：输入 SHA-256 一致、最终文本一致、partial 事件序列逐事件一致（chunk_index、文本、audio_time_s）、首个 partial 时间一致、endpoint 数量与事件序列一致、hotword 数一致、音频时长一致、sherpa-onnx 版本一致。每组 4 条样本（0–3.wav，以 sha256 标识）全部匹配；其中 3.wav 在两侧各产生 1 条 endpoint 事件且内容一致，其余样本无 endpoint。

中位解码耗时（每组 4 条样本；仅描述本次归档所依据的这一次运行，样本量小且为单机数据，不作性能结论；精确值见各 JSON 的 `decode_seconds_median`）：

| 组 | Rust（秒） | Python（秒） |
|---|---|---|
| raw | 0.556 | 0.578 |
| hotwords-en | 0.629 | 0.651 |
| hotwords-cjk | 0.611 | 0.636 |

**没有 Rust 峰值内存数据**：`ld-replay` 尚未采集峰值工作集，本归档只比较事件序列与解码耗时，不给出 Rust 侧内存数值；上文的 `401.6 MB` 是 Python 侧采集，两者不可直接对照。

三份 JSON 均不含 transcript / final_text 字段、绝对路径或录音内容；音频仅以 SHA-256 与文件名（如 `0.wav`）标识。

## Mac 补充基线

[`python-macos-2.0.3.json`](python-macos-2.0.3.json) 使用 Mac 开发环境的 Sherpa-ONNX 2.0.3，仅作补充。它不与 Windows 数据直接比较。

Rust 侧的 partial 事件、最终文本、解码耗时与首个 partial 时间已归档于上方比较报告；Rust 峰值内存仍待记录（见上节说明）。不要提交模型、音频、个人录音或词库。

历史 Python 基线入口已移到 [legacy/scripts/bench_rust_port_python.py](../../legacy/scripts/bench_rust_port_python.py)。输入校验、Rust 回放和结果比对保留在主工作区。历史 JSON 内的文件名记录采样时的路径。
