# CyIME 原生 Lua 插件（零魔改接入 LocalDictation）

这两个插件直接遵循上游 [Cyletix/CyIME](https://github.com/Cyletix/CyIME) 的 Lua 插件契约，不需要修改或重新编译 CyIME APK：

- `local-dictation-tool`（`type: tool`）：配合 CyIME 内置「在线语音 API」或下方的语音插件使用。订阅 `text_committed` 记住最近一次语音上屏文本，在工具栏打开「语音纠错」面板后，可查询同音候选、编辑错字并提交回 LocalDictation 服务端入库。
- `local-dictation-asr`（`type: speech`）：可选的原生 Lua 流式语音识别插件，通过 WebSocket `/v1/audio/stream` 实时推流 16 kHz PCM 音频，边说话边返回 `partial` 预览，松手后定稿。

## 打包为 `.xipk`

```bash
python3 scripts/build_cyime_plugins.py
```

产物输出在 `dist/cyime-plugins/`：

- `local-dictation-tool-0.1.0.xipk`
- `local-dictation-asr-0.2.1.xipk`

## 安装与配置

1. 先在电脑或服务器启动服务端：
   ```bash
   python3 -m local_dictation --model /path/to/x-asr serve --host 0.0.0.0 --port 8765
   ```
   如果没有本地 X-ASR 模型，也可转接上游 OpenAI 兼容识别（服务端仍会套用你的个人词库与数字/缩写规范）：
   ```bash
   python3 -m local_dictation serve --host 0.0.0.0 --port 8765 \
     --upstream-url https://api.siliconflow.cn/v1 \
     --upstream-key "$UPSTREAM_KEY" \
     --upstream-model FunAudioLLM/SenseVoiceSmall
   ```
2. **零魔改基础用法**：在 CyIME「设置 › 语音转文本 › 在线语音」填入 `http://<服务器IP>:8765/v1`（密钥未设 `--api-key` 时填任意非空字符如 `local`，模型填 `x-asr`）。
3. **手机端纠错闭环**：在 CyIME 插件管理中导入 `local-dictation-tool-0.1.0.xipk`，填写同一个服务端地址并授权自定义域名即可。
