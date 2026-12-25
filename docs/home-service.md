# 家庭语音服务

> 本页记录历史版本。从 [旧版目录](../legacy/README.md) 执行 Python / Go 命令。当前 Rust 版见 [Windows 听写说明](../README.md)。

在家用手机 CyIME 听写时，可以让同一局域网内的 Mac 或 Windows 运行 LocalDictation。服务器负责识别和词库，手机负责录音和上屏。公司单机离线使用见 [Windows 便携包](windows-portable.md)。

## 启动本地识别

准备中英 X-ASR INT8 模型目录，方式见 [README 的模型说明](../README.md#模型与源码目录)。Windows 从源码运行时可复用 [Windows 虚拟环境](../README.md#windows-从源码运行)，Mac 服务需要 Python 3.11 或更新版本。Mac 可在仓库根目录准备虚拟环境：

```bash
python3 -m venv .venv
.venv/bin/python -m pip install sherpa-onnx numpy sentencepiece pypinyin tomlkit
```

给启动服务的本机环境设置 `LOCAL_DICTATION_API_KEY`，使用自己生成的密钥。以下是 Mac 的局域网启动命令，Windows 用 `.\.venv\Scripts\python.exe` 执行同样的参数。替换模型目录为本机的实际路径。

```bash
.venv/bin/python -m local_dictation --model /path/to/x-asr serve \
  --host 0.0.0.0 --port 8765
```

在服务器本机打开 `http://127.0.0.1:8765/healthz`，检查 `ok`，带访问密钥的请求还可查看识别器 `provider`。手机上的连接步骤见 [CyIME 接入](../clients/cyime-lua/README.md)。Mac 服务和 CyIME 已联测。Windows 提供相同的服务入口，手机连接家庭 Windows 仍待实测。

## 数据与联网

| 项目 | 当前行为 |
| --- | --- |
| 局域网访问 | 默认绑定 `127.0.0.1`。监听局域网前必须设置密钥，手机需提供同一个密钥。密钥通过请求头发送。示例使用家庭局域网 HTTP，避免转发端口到公网。 |
| 录音归档 | 默认不写入 WAV。使用 `--save-audio` 开启后，上限默认 500 MB。已启用学习时仍可留存转写与纠错事件，分应用历史开关也适用于语料归档。 |
| 联网候选 | 本地 X-ASR 的基础听写在服务器本机完成。默认只提供本地纠错候选。显式加 `--online-correction` 后，纠错查询才可能把文本片段发给搜索或配置的模型服务。显式配置上游 ASR 则会将音频交给上游识别。 |
| 手机取词库 | 手机浏览器打开服务器上的 `/lexicon-transfer`，可以下载只含词条、别名、搭配线索和当前规则的 JSON，再带到离线 Windows。 |
| 统计与隐私清理 | 打开 `/lexicon-stats` 或调用 `/v1/lexicon/stats` 查看本机真实词汇与纠错统计；`/v1/privacy/app` 支持按应用停用历史或删除历史事件与归档录音。 |

默认配置、词库和语料目录位于 Mac 的 `~/.config/LocalDictation/` 或 Windows 的 `%LOCALAPPDATA%\LocalDictation\`。启用归档后，WAV 默认写入同目录下的 `utterances/`。运行日志记录时序和结果状态。旧版本留下的日志和 WAV 仍保存在原目录。

## 豆包语料对照

流式听写只运行 X-ASR，先保证预览和定稿延迟稳定。豆包结果用于定稿后的语料对照，不进入实时输入路径，也不参与默认纠错候选排序。后台补跑需要可读取的归档 WAV。要启用后台对照，启动服务时加 `--save-audio`，再在同一个密钥环境下运行：

```bash
.venv/bin/python scripts/doubao_idle_daemon.py --base-url http://127.0.0.1:8765
```

锁屏、桌面正在使用或通道忙时，豆包可能延后。对照结果只用于后续语料分析；SenseVoice 拼音模型的 B 方案仍需在个人留出语料上完成离线评估后再决定是否接入。
