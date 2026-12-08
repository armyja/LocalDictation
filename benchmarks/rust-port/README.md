# Rust 重写 P1 回放基线

[`inputs.json`](inputs.json) 固定了模型与四条上游 WAV 的 SHA-256、音频格式和 Python 解码配置。模型与音频留在本地/外置盘，不进入 Git。

## Windows x64 基线

[`python-windows-3.12-sherpa-1.13.8.json`](python-windows-3.12-sherpa-1.13.8.json) 是 Rust 验收平台的 Python 对照：Python 3.12.10 x64、Sherpa-ONNX 1.13.8、NumPy 2.5.3。`eval_replay.py --strict` 通过；18 条已学习候选 Top-5 为 1.0，17 条负例/格式用例误替换为 0、格式退化为 0。四条 WAV 的 `RTF p50 = 0.089`、`decode p95 = 979.2 ms`、峰值工作集约 `401.6 MB`。

Windows 的峰值内存由 `PROCESS_MEMORY_COUNTERS_EX.PeakWorkingSetSize` 采集。该数值是当前进程峰值工作集，不代表私有字节或整机内存。

## Mac 补充基线

[`python-macos-2.0.3.json`](python-macos-2.0.3.json) 使用 Mac 开发环境的 Sherpa-ONNX 2.0.3，仅作补充。它不与 Windows 数据直接比较。

Rust P1 需要在 Windows x64 上对相同输入记录 partial 事件、最终 raw 文本、解码时间、首个 partial 和峰值内存。不要提交模型、音频、个人录音或词库。
