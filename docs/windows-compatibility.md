# Windows 应用兼容性与本地数据

当前记录区分测试控件、历史应用测试和真实听写。修改应用版本、权限级别或编辑器类型后，需要重新核对输入框中的内容。

## 哪些场景有证据

| 输入位置 | 已验证的范围 | 尚需验证 |
| --- | --- | --- |
| Windows 标准 EDIT 测试控件 | 当前 Windows 自动测试验证空选区插入、替换选中内容、保留前后缀和多行模板 | 在具体应用中用物理按键录音、取消、定稿 |
| Microsoft Store 记事本的 RichEdit | 历史 Debug 合成纠错验证了「仅应用」、正文回读和重复拒绝，见[纠错验收记录](correction-bar-acceptance.md) | 当前 Release 用麦克风听写、手动点击纠错，以及「应用并记住」 |
| Edge 地址栏、网页文本框、资源管理器 | 历史记录只有部分流程日志。网页样例已打包，可独立复测 | 实际正文、光标和选区回读，同一窗口换输入框后停止向原位置写入 |
| Chrome、Word、VS Code、聊天软件 | 本轮没有足够的逐应用实测证据 | 分别验收首次写入、增量改写、松键和撤销，不能由标准 EDIT 的结果外推 |
| 密码框、只读框、失去焦点或权限不同的窗口 | 有安全拒绝相关的单元测试和历史记录 | 真实应用中应保持原文。没有在当前桌面触发 UAC 或做全局按键注入 |

复测请使用空白文档和虚构词句，记录应用版本、控件类型、权限和输入方式。先在前后缀之间插入，再选中一段替换。分别复核边说边写、松键只定稿一次、取消与中途换框。看目标控件的最终内容，不能只凭气泡、事件到达或没有报错判定通过。离线 WAV 回放只验证识别链路。

## 数据存放和传输

| 数据 | 触发条件和位置 |
| --- | --- |
| 听写键、开关、模板等 | 设置保存在 `settings.toml`。默认目录为 `%LOCALAPPDATA%\LocalDictation`，可使用 `LD_SETTINGS_DIR` 或指定设置路径。可从「关于」进入 |
| 词库、规则、个人学习证据 | 以默认文件名为例，存于 `settings.lexicon.sqlite3` 和相关 SQLite 文件。关闭个人学习不会抹除原有数据，导出的词库也可能含人名 |
| 用于评测的修改词对 | `save_eval_cases` 默认关闭。开启后，符合条件的修改或撤销可追加到设置旁的 `eval_cases.jsonl`。筛选后的短词仍可能含个人信息 |
| 音频和诊断 | 调试构建显式设置 `LD_CAPTURE_WAV` 才启用该会话 WAV 抓取入口。Release 不启用此入口。开发日志、回放结果、截屏和备份可能含路径或文字 |
| 可选服务 | 开启桌面润色时，定稿会交给本机 Ollama。内置 WebSocket 识别服务独立开关，默认关闭，仅绑定回环地址，不走桌面润色。通过隧道跨机使用时，音频会传到所选识别主机 |

升级或还原前退出常驻程序和设置窗口，备份整个数据目录。反馈问题时只提交复现必要的信息，去除文本、音频、个人词条和本机路径。

## 随包许可与签名

| 组件 | 包内核对位置 |
| --- | --- |
| LocalDictation 自有代码 | `LICENSE.txt`，对应仓库 [MIT 许可](../LICENSE) |
| X-ASR、Silero VAD | `licenses/X-ASR-LICENSE.txt` 和 `licenses/Silero-VAD-LICENSE.txt`。轻量包保留许可说明，模型另备 |
| sherpa-onnx、ONNX Runtime | `licenses/sherpa-onnx-LICENSE.txt`、`licenses/ONNX-Runtime-LICENSE.txt` 和 `licenses/ONNX-Runtime-ThirdPartyNotices.txt` |
| Rust 标准库和依赖 | `licenses/Rust-library-notices.html` 和 `licenses/Rust-dependencies.txt`。`licenses/COMPONENTS.txt` 列出来源 |

以上文件名对应[新版打包流程](rust-windows-packaging.md)。当前自动构建产出未签名测试包。若启用代码签名，需先确定发布者身份、签名服务和费用，再把签名安排在编译完成与计算清单之间。验收时用 `Get-AuthenticodeSignature` 核对三个程序的签名状态和发布者，之后从实际分发 ZIP 重新验证文件哈希。本轮未申请证书，也未配置签名凭据。
