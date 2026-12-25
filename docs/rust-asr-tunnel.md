# 升级到仅回环监听的 Rust ASR

Rust 内置服务只绑定 IPv4 回环。以前直接访问服务器局域网地址或 Tailscale 地址的客户端，升级前请先规划访问方式。仅替换程序不会启用 SSH，不会修改防火墙，不会自动安装服务。直接发送 Bearer 头也不会打开远程端口。能访问同一台电脑回环接口的进程仍可以使用服务。

## 本机

本机实时客户端继续使用 `ws://127.0.0.1:8766/v1/realtime`。端口跟随设置页。支持 PCM16 的 JSON / Base64 实时会话。Windows 常驻听写本身使用本地模型，无需启动隧道。

开启服务后，端口监听和 `/healthz` 健康检查都不会加载识别模型。首次语音 WebSocket 握手成功后才加载，客户端请为第一条识别结果预留数秒。诊断日志中的 `diag ws model loaded` 记录加载耗时。健康检查只表示监听正常。若模型不可用，语音连接会返回错误，修复模型后可重新连接。

并发连接共享服务端识别器，每条流单独保存识别状态。最后一条语音连接断开后默认等待 300 秒释放服务端模型，可在设置中保存空闲秒数（`server_idle_seconds`，1 到 86400）。保留连接会保留模型，断开后再次冷启动需要重新加载。本机听写的识别器独立运行。

## 本机服务和协议

在 Beta.1 的「听写键」底部或后续源码的「本机服务」开启。后续源码会分别显示常驻程序报告的实际监听地址和设置里保存的端口。两者不同时优先用实际地址。显示未监听或无法确认状态时，可用同机的 `GET /health` 或 `GET /healthz` 核对。`GET /v1/models` 和 `GET /models` 可查询模型标识。服务跳过桌面词库、改口整理和 LLM 润色。

WebSocket 使用 JSON 文本帧。按以下顺序发送一条语音。

1. 发送 `{"type":"session.update","session":{"audio":{"input":{"format":{"rate":16000}}}}}`，等待 `session.updated`。缺省为 16000 Hz，支持 8000 到 192000 Hz 的整数采样率，服务端重采样到 16000 Hz。
2. 分块发送 `input_audio_buffer.append`。`audio` 为单声道小端 PCM16 裸数据的 Base64，不含 WAV 头。收到 `conversation.item.input_audio_transcription.delta` 时，可用 `snapshot` 替换当前预览以反映回改。
3. 一句结束发送 `input_audio_buffer.commit`。`input_audio_buffer.committed` 表示已提交，`conversation.item.input_audio_transcription.completed` 的 `transcript` 才是该句定稿。
4. 不再继续听写时发送 `session.finish` 并等待 `session.finished`。

## 另一台 Windows 客户端

前提是服务器已允许该账户通过 SSH 做本地转发，客户端已有可用公钥身份和经核验的主机密钥记录。脚本使用系统 OpenSSH，跳过继承的 SSH 配置，要求已知主机和非交互式公钥登录。不会自动接受新密钥，不使用密码，不转发认证代理。需要自定义跳板、非默认身份或其他策略时，请继续用管理员已配置的隧道，确认两端的 ASR 监听地址均为 127.0.0.1。

脚本的 Address 接受 192.168.0.0/16 或 100.64.0.0/10 中的 IPv4 地址。请在**客户端**用实际地址和登录名替换下方变量。第一条只让 OpenSSH 展示配置，第二条才发起连接，需保持终端运行。退出时按 Ctrl+C。

```powershell
.\scripts\windows\ld-asr-tunnel.ps1 -Address $ServerAddress -Login $Account
.\scripts\windows\ld-asr-tunnel.ps1 -Address $ServerAddress -Login $Account -Connect
```

默认从客户端 127.0.0.1 的 18766 端口转发至服务器 127.0.0.1 的 8766 端口。可显式指定 LocalPort、AsrPort 和 SshPort。连接建立后客户端使用 `http://127.0.0.1:18766/healthz` 检查健康状态，实时地址为 `ws://127.0.0.1:18766/v1/realtime`。端口转发建立成功并不能保证远端模型已经就绪。服务更换端口时须同步更新 AsrPort 并重连。

## 手机与协议边界

已有手机 SSH 客户端能够建立相同的**本地转发**时，把仓库 CyIME Lua 语音插件的服务器基址设为 `http://127.0.0.1:18766`。隧道必须运行在使用此地址的客户端设备上。手机无法访问另一台 Windows 客户端的本机回环。手机宿主若不支持保持隧道，请继续使用已有受保护网关。

Rust 支持该插件的健康检查，以及 `/v1/audio/stream` 上的 16 kHz 单声道 PCM16LE 二进制音频、partial、finish、final 和 cancel。两种协议共用识别模型，每连接独立流。这里仅提供声学转写，不包含 Python 网关的纠错、历史、个性化热词模式或 HTTP 文件转写。加密和远端身份核验由 SSH 提供，内置服务本身没有 TLS 或令牌校验。不要将本机转发地址改成通配地址。

## 如何复核

运行 `scripts/windows/test-asr-tunnel.ps1` 验证 OpenSSH 展开的配置和地址限制。该检查不登录远端。在带模型及运行库的隔离环境单独运行 `slow_reader_times_out_while_other_streams_and_rebind_releases_model`，检查慢读超时、并行真语音、两种协议的同一录音结果、端口切换与停机内存。仍需用实际设备确认 SSH 权限、隧道存活和输入法宿主行为。

[OpenSSH 客户端参数](https://man.openbsd.org/ssh.1) 和 [SSH 配置项](https://man.openbsd.org/ssh_config.5) 说明本地转发及主机密钥检查选项。
