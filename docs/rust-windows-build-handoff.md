# Rust Windows 构建交接

## 源码状态

- Canonical branch：`rust-rewrite`；当前 HEAD：`39128cf3bbec2ded9fd789e74bcad28680b347dd`。
- Worktree 有未提交改动；本任务没有 commit/push。改动包含工作区 manifest/lock、`ld-core`、`ld-asr-sherpa`、`ld-replay`、`ld-settings`、`ld-windows`、差分测试和 Rust 迁移文档。Windows 端 `main.rs` 的模型路径接线及 W1 的 `model_path.rs` 也仍未提交。
- Canonical workspace 成员：`crates/ld-core`、`crates/ld-asr-sherpa`、`apps/ld-replay`、`apps/ld-windows`、`apps/ld-settings`。快照还含仓库测试、脚本、原 Python 实现和项目文档；模型、Git 元数据和 Cargo 构建产物不属于源码快照。

## 安全同步到 Windows

1. 从 canonical worktree 生成源码归档；排除 `.git`、`target`、`.venv` 和模型目录。通过配置好的 SSH alias 和 `scp` 将归档传到 Windows checkout 外的唯一 staging 目录，再解压到该 staging 目录。
2. 先核对 branch/HEAD 和关键文件哈希。将 staging 内容以**非删除式**覆盖同步到 checkout，例如：

   ```text
   robocopy <STAGE> <WIN_CHECKOUT> /E /COPY:DAT /R:1 /W:1 /XD target .git .venv models
   ```

   `/E` 只复制和覆盖源中存在的文件，保留目标端多余文件与本地环境。禁止使用 `robocopy /MIR`、`/PURGE`、移动选项、清空目标目录、`cargo clean` 或任何会删除目标端现有文件的变体。新建 staging 目录，不要拿 checkout 当解压 staging。

## Windows 构建与测试

在 checkout 目录、MSVC 环境中运行；`<VCVARS64.BAT>` 是该机器实际安装的 vcvars 脚本路径。使用独立 Cargo target 子目录可避免覆盖正在运行的 release 程序：

```bat
call "<VCVARS64.BAT>"
cd /d <WIN_CHECKOUT>
set "CARGO_TARGET_DIR=target\canonical-gate"
cargo fmt --all -- --check
cargo check --workspace
cargo check --workspace --tests
set "LD_LEXICON_EDITOR_OPS=target\runtime-testdata\ld-lexicon-editor-diff.jsonl"
set "LD_MIGRATE_EXPECT=target\runtime-testdata\ld-migrate-diff-expected.json"
set "LD_RUNTIME_EXPECT=target\runtime-testdata\ld-runtime-diff-expected.json"
set "LD_SUGGEST_EXPECT=target\runtime-testdata\ld-suggest-diff-expected.json"
set "LD_UTTERANCES_OPS=target\runtime-testdata\ld-utt-ops.jsonl"
set "LD_UTTERANCES_EXPECT=target\runtime-testdata\ld-utt-expected.json"
set "LD_MODEL_DIR=models\sherpa-onnx-x-asr-480ms-streaming-zipformer-transducer-zh-en-punct-int8-2026-06-05"
cargo test --workspace
cargo build --release -p ld-windows -p ld-settings
```

### 门禁结果

- 当前快照在 Windows 上：fmt、workspace check、check `--tests`、workspace tests 和 release build 均通过。
- `cargo test -p ld-windows`：model path / mouse hook library 16 项通过；app 27 项通过，1 项 MOUSE5 原生拦截测试因需要交互桌面而 ignored。
- Windows workspace tests 使用 checkout 中已有的 6 组差分语料，以及 `LD_MODEL_DIR`。W1 的 Mac gate 使用完整差分变量，273 passed / 0 failed / 0 ignored；不要将 Mac 的全量语料结果冒充 Windows 结果。
- 首次 Windows workspace test 曾从 System32 加载 ONNX Runtime 1.17.1，Sherpa 要求 API 28，随后以 access violation 退出。将 release 目录内正确的 ONNX Runtime / Sherpa DLL 复制到对应两个测试 harness 输出目录后，workspace test 通过。若复现该错误，先核对 test harness 可执行文件同目录 DLL 版本，不要改源码或系统策略。
- W3 回报的首次启动错误原文：`ld-windows: 找不到本地 X-ASR 模型目录；请通过 --model-dir 指定 sherpa-onnx-x-asr-480ms-streaming-zipformer-transducer-zh-en-punct-int8-2026-06-05`。根因是旧实现从 `target/canonical-gate/release` 只上溯两层，没有搜索到仓库根目录的 `models`。

## 模型定位与交付布局

- W1 提供纯路径 API：`ld_windows::model_path::{MODEL_DIR_NAME, resolve_model_dir(explicit, exe_dir, cwd), candidate_dirs}`。当前 `main.rs` 保留 `current_exe` / `current_dir` 错误处理，再委托该 API；不再维护重复的模型目录常量或路径算法。
- 搜索优先级：显式 `--model-dir`；exe 旁置 `models/<MODEL_DIR_NAME>`；exe 目录向上最多 6 层的 `models/<MODEL_DIR_NAME>`；最后是 cwd 下的同名模型目录。搜索范围有界，不扫描全盘。
- 已验证固定模型归档 SHA-256：`FA5F63D618E5A01526E275A358BB7772E403F84808A4769FBA52CFFD8160BF74`。该值来自仓库脚本 `scripts/download-model.ps1` 内固定的 `$sha256` 常量；脚本下载后先校验归档哈希，再解压并检查必需模型文件。模型随包交付，运行时完全离线。
- 交付目录约定：`target/canonical-gate/release` 中并排放置两个 exe、运行 DLL 和 `models/<MODEL_DIR_NAME>`。即使启动时 cwd 改变，exe 旁模型目录仍会优先命中。若分发到新目录，需连同 `models/<MODEL_DIR_NAME>` 一起复制，或用 `--model-dir` 指定已有模型目录。

## 产物与职责边界

- `cargo build --release -p ld-windows -p ld-settings` 输出 `target/canonical-gate/release/ld-windows.exe`、`ld-settings.exe`，并由构建脚本放入 `onnxruntime.dll`、`onnxruntime_providers_shared.dll`、`sherpa-onnx-c-api.dll`、`sherpa-onnx-cxx-api.dll`。exe 与 DLL 必须同目录，不能依赖 System32 中可能版本不匹配的 DLL；测试 harness 如遇 ORT API mismatch，需将 release DLL 复制到 harness 输出目录。当前交付 `ld-windows.exe` SHA-256：`6CA0EA2E56AF5340E3DFA02ED5F67077978F8619E4FEFC888FEA4EA9AAC5109D`。保留现有 target 内容，不清理。
- Windows 构建后续由 Developer 3 接手。W3 只做交互式启动、托盘/设置基础点击、截图及现有日志回传；W3 不构建、不搜索模型/磁盘目录、不检查或终止旧进程。失败时回传原始错误和截图。
- Windows checkout 的 `.venv` 曾被先前的镜像同步误删；Rust 的 fmt/check/test/release 构建不依赖 Python venv。本交接不重建或恢复它。

## gate27 遗留与 gate28 交接口径

- gate27（f79c15a）D3 验证未完成：STEP5 一次 lzma-sys/rustc 0xc0000409（0.4GB 空闲 RAM）同 target 重跑通过；STEP7 触 14 分钟上限时 `win32::settings_launch_tests::settings_process_start_failure_reports_path_and_os_error` 仍 >60s；其余 16/17 harness 370/0；docs 未开始；无 ZIP。判环境/资源嫌疑（源码无无界等待），不重打包 f79c15a。
- gate28 起：14 分钟上限保留；STEP7 或任一 harness 复发悬挂时 D3 先回传现场（悬挂 harness 名、空闲 RAM、进程树快照）再杀进程树；gate28 包从 978a23f 出。
- W3 实测矩阵：每目标记录 `diag target tier:` / `diag target refusal:` 行与上屏/纠错/取消结果，作为目标支持矩阵证据。

## 当前未完成项

- W3 尚未确认新版并排模型包启动成功；托盘与设置窗口的交互验收仍待完成。
- MOUSE5 `SendInput` 原生 hook 测试仍需交互桌面验收；SSH 下保持 ignored。
