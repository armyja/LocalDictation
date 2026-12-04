---
title: LocalDictation
description: Windows 侧键与手机 CyIME 协同的本地离线中文语音输入法——按住说话、松手定稿、上下文消歧与零打字自学习。
---

LocalDictation 把 **流式离线识别（X-ASR INT8）**、**个人词库自学习** 与 **低频本地小模型上下文消歧** 分层解耦，既保留毫秒级边说边打，又避免单次改字或跨语种同音词污染词库。

- [顶层设计与架构权衡]({{< relref "docs/design-decisions" >}})
- [系统架构与原理]({{< relref "docs/architecture" >}})
- [家庭语音服务]({{< relref "docs/home-service" >}})
- [Windows 离线便携包]({{< relref "docs/windows-portable" >}})
- [手机 CyIME 插件接入]({{< relref "docs/cyime-lua" >}})
- [手机优先路线图]({{< relref "docs/mobile-first-roadmap" >}})
{.cards}
