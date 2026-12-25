# 构建和核验 Windows x64 测试包

主分支 `main` 维护面向 Windows x64 的 Rust 版。已经发布的 [Beta.1](https://github.com/armyja/LocalDictation/releases/tag/v0.1.0-beta.1) 只有原版便携包。下文介绍后续构建。

| 文件名结尾 | 包中内容 | 用法 |
| --- | --- | --- |
| `-portable.zip` | 三个 Release 程序、四个运行库、X-ASR、Silero、许可与校验清单 | 解压到新目录，退出旧程序，运行 `ld-windows.exe` |
| `-light.zip` | 与便携包使用相同的程序和运行库，省略模型 | 从已校验的便携包复制整个 `models` 到程序旁，或用 `--model-dir` 指向 X-ASR。人声检测另需 `models/silero_vad.onnx` |
| `-debug-<提交>.zip` | 调试程序、输入验证工具、运行库和 `fixtures/input-targets.html` | 仅供开发验证，含调试控制入口，不作为发布附件 |

## 本地构建

在干净的 `main` 工作区使用 MSVC x64 工具链、Rust 1.100.0 和 Python 3.12。Python 只参与构建与检查。录音动画来自 `apps/ld-windows/assets/recording_indicator`，输入样例来自 `apps/ld-edit-harness/fixtures`。Rust 工作区不需要安装历史版或恢复旧测试目录。

```powershell
$target = 'x86_64-pc-windows-msvc'
python -B -m unittest discover -s scripts/tests
cargo test --release --locked --workspace --target $target --no-fail-fast
cargo build --release --locked --target $target -p ld-windows -p ld-settings -p ld-replay --bins
```

各步成功后再继续。首次构建需要获取依赖。使用外部 sherpa-onnx 运行库时，请使用匹配的 x64 共享库，确认测试进程会从该目录加载 DLL。仓库内含存储兼容性用的四句合成对照数据。带外部语料、输入设备或特定应用的测试仍有各自的运行条件。

从上方 Beta.1 下载 `LocalDictation-v0.1.0-beta.1-windows-x64.zip`，传给 `--seed`。脚本只读取固定清单内的运行库、模型和许可。旧包中的 EXE、设置、文字和数据库不会进入新包。`--out` 需为空，`--build` 必须指向刚从当前提交编译的 Release 目录。更换模型、Rust 版本、依赖或运行库时，先审核许可和校验值并同步更新脚本。

```powershell
python -B scripts/windows/package_beta.py --build "target/$target/release" --seed ./LocalDictation-v0.1.0-beta.1-windows-x64.zip --out dist --ref refs/heads/local-verification
```

核对 ZIP 旁的 `.sha256` 与 `Get-FileHash -Algorithm SHA256` 的输出。解压后按 `SHA256SUMS.txt` 逐文件校验，核对 `README.txt` 中的源码提交。对两包分别用 `ld-replay.exe --model-dir <模型目录> --audio <同一条样例.wav>`，比较退出码、定稿和识别错误。离线回放不覆盖麦克风、物理按键、目标窗口上屏或安全桌面。

### 旧的跨机调试流程

`scripts/gate_pipeline.sh` 仅用于已经配置独立 Windows 构建机和外部交付脚本的环境。显式传入 `--host` 和 `--root`，或设置 `LD_GATE_HOST`、`LD_GATE_ROOT`。目录使用带盘符的绝对路径。每轮给 `--gate` 选择新名字。`--skip-windows` 只做本地检查，不连接远程机器或交付文件。单独运行 `scripts/windows/ld-gate-run.ps1` 时，传入 `-Gate`、`-Stage` 和可选的 `-Root`，它使用 Cargo 默认输出位置，再把所需调试文件复制到该轮独立目录。

## 自动检查和发布边界

- 向 `main` 推送相关代码时，Windows 工作流运行回归、构建及打包读回。普通推送没有 Release 写权限。手动构建可保留 7 天的构建附件。
- 仅当本仓库推送的 `vX.Y.Z-beta.N` 标签指向 `main` 历史中的提交时，工作流才可以生成 GitHub **预发布草稿**。工作流复核标签仍指向本次提交、两个包及校验文件齐全，不覆盖已有版本。正式公开前由维护者核对后手动发布。普通分支、稳定版标签和手动运行都不会创建草稿。
- 文档构建使用 `scripts/build_oink_docs.py` 和 OINK。向 `main` 推送文档时只检查站点。构建与测试通过后，在 GitHub Actions 打开 `docs-pages.yml`，手动选择 `main` 并勾选 `deploy`。站点重新构建并通过 `github-pages` 环境检查后才会发布。
