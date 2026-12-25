> 历史版本说明。当前 Rust 版见 [Windows 离线听写](../README.md)。

> 本目录保留 Python 听写、Go 设置界面、专用评测脚本和原测试。以下命令从仓库根目录执行 `cd legacy` 后再运行。旧版打包读取上级目录的文档、许可与下载脚本。请使用单独的虚拟环境，避免用旧版启动入口覆盖正在使用的程序或数据。Rust 构建、调试样例、录音动画与预发布包独立于本目录。

# Local Dictation · 按住鼠标侧键，说话就上屏

浏览网页、回消息或写邮件时，把光标放进输入框，**按住鼠标侧键 MOUSE5 说话**。文字边说边出现在光标处，松手后定稿。

- **本地离线，轻量运行。** Windows x64 上用 CPU 运行一个内置选定的中英模型，模型约 134 MB，开箱就能用。语音和听写文字在本机处理。
- **一次按住就能输入。** 在当前输入框直接听写，日常不用切窗口、按回车或复制粘贴。
- **录音状态看得见。** Windows 可在鼠标旁显示半透明脉动麦克风提示；设置页可关闭。
- **常用人名和术语可以越用越准。** 纠错确认后会记入本机词库。以后遇到同音错写，在纠错候选里能找到正确术语。已确认的多字原词可按原样匹配纠正。

## 选择用法

| 场景 | 从这里开始 |
| --- | --- |
| 公司或单机 Windows 侧键听写 | [Windows 离线便携包](../docs/windows-portable.md)，识别、上屏和词库都在本机运行 |
| 家里用手机 CyIME 听写 | [家庭语音服务](../docs/home-service.md) + [CyIME 接入](../clients/cyime-lua/README.md)，音频发到你自己的局域网电脑 |
| 把家里学到的词带到公司 | [导出与离线导入词库](../docs/windows-portable.md#从家庭服务导入个人词库) |

## Windows 快速开始

1. 解压 [Windows 便携包](../docs/windows-portable.md)，打开 `LocalDictation.exe`。
2. 首次启动时，在「设置」的「听写键」页按一下鼠标侧键，确认识别出的键并保存。侧键布局因鼠标而异，也可直接选 MOUSE5。
3. 把光标放进输入框，按住选定侧键说话，松手定稿。

## Windows 从源码运行

安装 [Git for Windows](https://git-scm.com/install/windows) 和 [Python 3.14 x64](https://www.python.org/downloads/windows/)，保留 Python 的 `pip` 和 Tcl/Tk。以下命令在 PowerShell 中执行。可先切换到任意有写权限的工作盘。

```powershell
git clone https://github.com/armyja/LocalDictation.git
Set-Location LocalDictation
py -3.14 -m venv .venv
$python = '.\.venv\Scripts\python.exe'
& $python -m pip install -r requirements-windows.txt

$model = powershell.exe -NoProfile -ExecutionPolicy Bypass -File ..\scripts\download-model.ps1
& $python -m local_dictation --model $model wav (Join-Path $model 'test_wavs\0.wav') --partials
```

上面的自检应该打出多行 `partial:` 和一行 `final:`。看到最终稿后，在同一个 PowerShell 窗口启动听写：

```powershell
& $python -m local_dictation --model $model live
```

源码启动后默认用 **MOUSE5** 听写。打字、点击或切换焦点会中止本轮上屏。安装依赖和首次下载模型需要联网。要使用 MyGo 听写键窗口，可在旧版目录用 Go 1.27.3 或更新版本执行：

```powershell
Push-Location gui
go build -ldflags '-H windowsgui' -o LocalDictationSettings.exe .
Pop-Location
```

### 更换按住说话的键

右键托盘打开「设置」，用侧边栏切换听写键、个人词库、改字建议和数据配置。程序运行时会拦截选定的侧键，避免浏览器或资源管理器同时执行导航。也可以改 `settings.toml` 中的 `hotkey`，或用 `live --hotkey F8` 临时覆盖。详见 [Windows 听写交互](../docs/windows-dictation.md)。

### 本地纠错、上下文与模板

日常遇到重复错词，可选中错词按 **F9**。在托盘「设置」的个人词库页，可以批量添加变体、设置缩写或试句预览。经常输入的段落可以配置成语音模板，模板键可选用 F10。[个人词库用法](../docs/tray-and-settings.md#在个人词库里编辑词汇和缩写) · [个性化和模板说明](../docs/offline-personalization.md) · [产品路线图](../docs/mouse-first.md)

英文缩写默认会被拼回去：说「我用 H T M L 写页面」得到 `我用 HTML 写页面`，缩写表同时交给解码器，多数情况直接就不拆。想一律拼接把 `join_letters` 设为 `"always"`，想自己补充缩写用 `letter_words`。见 [英文缩写](../docs/english-letters.md)。

数字默认已经转成阿拉伯写法：说「一百加三等于一百零三」得到 `100+3=103`，说「百分之七十六」得到 `76%`，说「一九二点一六八点一点一」或「幺九二点幺六八点幺点幺」都得到 `192.168.1.1`，说「幺三八零零幺三八零零零」得到 `13800138000`。想保留汉字就把 `number_style` 设为 `"off"`，只转数字而保留「加」「等于」就设为 `"arabic"`。规则和边界见 [数字与算式转写](../docs/numbers.md)。

## 模型与源码目录

脚本从 Sherpa-ONNX 的发布页下载带标点的中英 **X-ASR 480 ms INT8 流式模型**（约 134 MB），验证 SHA-256 后解压到仓库根目录的 `models/`。也可直接下载同一归档，在本地解压，然后把 `--model` 指向包含 `tokens.txt`、`encoder.int8.onnx`、`decoder.onnx`、`joiner.int8.onnx` 和 `bpe.model` 的目录。`bpe.model` 是热词和英文缩写表切分词元用的，缺了会启动失败。样例音频随归档提供。[模型说明](https://k2-fsa.github.io/sherpa/onnx/x-asr/index.html#streaming-models) · [官方归档](https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/sherpa-onnx-x-asr-480ms-streaming-zipformer-transducer-zh-en-punct-int8-2026-06-05.tar.bz2)

| 路径 | 用途 |
| --- | --- |
| [`local_dictation/core.py`](local_dictation/core.py) | 平台无关的 PCM 会话、流式预览和定稿事件 |
| [`local_dictation/provider.py`](local_dictation/provider.py) | 可插拔 ASR Provider 契约、X-ASR 与上游兼容适配器 |
| [`local_dictation/lexicon.py`](local_dictation/lexicon.py) | SQLite 个人语言库、不可变纠错事件、导入导出与隐私控制 |
| [`local_dictation/server.py`](local_dictation/server.py) | OpenAI `/v1/audio/transcriptions` 兼容网关与纠错学习 HTTP 接口 |
| [`local_dictation/sherpa_cpu.py`](local_dictation/sherpa_cpu.py) | X-ASR 的本机 CPU 解码 |
| [`clients/cyime-lua/`](../clients/cyime-lua/README.md) | CyIME 原生 Lua 纠错助手与个人语音插件源码 |
| [`docs/home-service.md`](../docs/home-service.md) | 家庭服务部署、安全设置和可选 Mac 豆包对照 |
| [`docs/mobile-first-roadmap.md`](../docs/mobile-first-roadmap.md) | 手机优先路线图、实测与待验收范围 |
| [`local_dictation/windows.py`](local_dictation/windows.py) | Windows 录音、听写状态和差分上屏的协调 |
| [`local_dictation/tail.py`](local_dictation/tail.py) | 松手后的补录时长与安静判断 |
| [`local_dictation/numbers.py`](local_dictation/numbers.py) | 把汉字数字、百分比、地址和算式转成阿拉伯写法 |
| [`local_dictation/letters.py`](local_dictation/letters.py) | 缩写表，拼接被拆开的英文单字母 |
| [`local_dictation/personalization.py`](local_dictation/personalization.py) | 纠错规则、本场热词候选、模板匹配和 text 转写入口 |
| [`local_dictation/settings.py`](local_dictation/settings.py) | 带注释的配置读写、旧 JSON 迁移和变更检测 |
| [`local_dictation/win32.py`](local_dictation/win32.py) | Windows 热键、焦点检查和模拟键盘输入 |
| [`scripts/download-model.ps1`](../scripts/download-model.ps1) | 下载、校验、解压固定版本模型 |
| [`docs/design-decisions.md`](../docs/design-decisions.md) | 顶层四层管线设计、踩坑复盘、业界对照与小模型消歧权衡 |
| [`docs/architecture.md`](../docs/architecture.md) | Mermaid 架构、技术参考和验证记录 |

运行单元测试可执行 `& $python -m unittest discover -s tests`。`--model`、`--settings`、`--threads` 是全局参数，要写在 `wav` 或 `live` 之前。自己的 WAV 需为 16 kHz、单声道 PCM16。模型、音频、运行时和构建产物保存在本地，仓库只跟踪源码与文档。可选的打包流程见 [Windows 便携包](../docs/windows-portable.md)。
