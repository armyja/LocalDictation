# 手机 CyIME 接入 LocalDictation

用原生 Lua 插件接入 [Cyletix/CyIME](https://github.com/Cyletix/CyIME)，无需改 APK。先准备 [家庭语音服务](../../docs/home-service.md)，手机和服务端电脑连同一局域网。下文的 `HOST` 指服务器的局域网地址，端口与服务的 `--port` 一致，默认是 `8765`。

## 选择语音入口

| 入口 | 配置 |
| --- | --- |
| CyIME 内置在线语音 | 在线语音 API 地址填 `http://HOST:8765/v1`，对应服务端的音频上传接口。 |
| LocalDictation 流式插件 | 导入 `local-dictation-asr` 后选为语音入口。服务端地址填 `http://HOST:8765`，插件会拼接 WebSocket 路径并边说边显示预览。 |

两个插件都支持保存多个服务端地址。在插件设置中添加“家里”“VPN”等地址，再在“当前使用的服务端”下拉框切换；访问密钥仍单独配置。升级时原来的单个服务端地址会作为“旧配置”保留，不需要重新输入。使用插件时，在 CyIME 中授权访问这些服务器地址。

## 纠错助手

`local-dictation-tool` 可搭配任一语音入口使用，服务端地址填 `http://HOST:8765`。语音定稿后打开「语音纠错」，服务端只用 X-ASR 定稿、个人拼音词库、当前句子和已确认经验排序候选；纠错面板不启动豆包、联网搜索或大模型。候选默认只改本次；点面板中的学习模式按钮后，选中候选才会同时记入个人词库。录音文字无法唯一对应某条语音时，服务端会停止自动关联，避免把纠错学到另一句话。

## 从源码打包

在仓库根目录执行：

```bash
python3 scripts/build_cyime_plugins.py
```

当前清单要求 CyIME `1.15.101` 或更新版本。输出到 `dist/cyime-plugins/`，文件名随各插件的 `manifest.yaml` 版本变化，当前是：

- `local-dictation-asr-0.3.3.xipk`
- `local-dictation-tool-0.5.7.xipk`

在 CyIME 的插件管理中导入所需的文件。
