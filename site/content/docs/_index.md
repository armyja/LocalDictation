---
title: 文档中心
linkTitle: 文档
description: LocalDictation（Rust 版）的安装使用、功能总览、配置参考、技术架构、本机服务、评测与构建指南。
aliases:
  - /docs/design-decisions/
  - /docs/home-service/
  - /docs/cyime-lua/
  - /docs/windows-portable/
  - /docs/windows-dictation/
  - /docs/offline-personalization/
  - /docs/mobile-first-roadmap/
  - /docs/mouse-first/
  - /docs/tray-and-settings/
  - /docs/english-letters/
  - /docs/numbers/
type: docs
icon: fa-solid fa-book
sidebar_root_for: self
sidebar_root_link_self: true
menus:
  main:
    identifier: docs
    weight: 10
cascade:
  type: docs
  footer_style: slim
---

## 从这里开始

- **第一次听写**。按[安装与快速开始]({{< relref "docs/start" >}})把一句话写进记事本，再试试[功能总览]({{< relref "docs/features" >}})里的三个练习。
- **经常说到的名字总是识别错**。查看[个人词库与停顿]({{< relref "docs/personal" >}})，按[配置与快捷键]({{< relref "docs/configuration" >}})设置选词快捷键。
- **输入框里没有出现结果**。先核对[应用兼容性与隐私]({{< relref "docs/compatibility" >}})中的目标保护条件。想了解停顿与改口如何处理，可读[改口与试算]({{< relref "docs/repair" >}})。

## 接入与开发

- 想在另一台电脑使用识别服务，请先看[本机服务与隧道]({{< relref "docs/service" >}})。
- 想读源码，从[技术架构]({{< relref "docs/architecture" >}})的流程图和源码入口开始，再看[开发清单]({{< relref "docs/development" >}})。
- 要比较不同版本，请查看[识别回放与评测]({{< relref "docs/benchmarks" >}})和[构建与校验]({{< relref "docs/packaging" >}})。

## 历史资料归档（Python / Go 旧版）

旧版 [Python 和 Go 文档](https://github.com/armyja/LocalDictation/blob/feature/windows-focused-target-support-20261209/legacy/README.md) 保留在仓库的 `legacy/` 目录中。以下设计记录保留作背景参考，部分命令与架构仅适用于历史版本。

- [顶层设计与权衡](https://github.com/armyja/LocalDictation/blob/feature/windows-focused-target-support-20261209/docs/design-decisions.md)
- [历史系统架构（Python / Go）](https://github.com/armyja/LocalDictation/blob/feature/windows-focused-target-support-20261209/docs/architecture.md)
- [家庭语音服务](https://github.com/armyja/LocalDictation/blob/feature/windows-focused-target-support-20261209/docs/home-service.md)
- [手机 CyIME 接入](https://github.com/armyja/LocalDictation/blob/feature/windows-focused-target-support-20261209/clients/cyime-lua/README.md)
- [Windows 便携包](https://github.com/armyja/LocalDictation/blob/feature/windows-focused-target-support-20261209/docs/windows-portable.md)
- [Windows 听写交互](https://github.com/armyja/LocalDictation/blob/feature/windows-focused-target-support-20261209/docs/windows-dictation.md)
- [离线个性化与稳字](https://github.com/armyja/LocalDictation/blob/feature/windows-focused-target-support-20261209/docs/offline-personalization.md)
- [手机优先路线图](https://github.com/armyja/LocalDictation/blob/feature/windows-focused-target-support-20261209/docs/mobile-first-roadmap.md)
- [产品路线图](https://github.com/armyja/LocalDictation/blob/feature/windows-focused-target-support-20261209/docs/mouse-first.md)
- [托盘与设置界面](https://github.com/armyja/LocalDictation/blob/feature/windows-focused-target-support-20261209/docs/tray-and-settings.md)
- [英文缩写](https://github.com/armyja/LocalDictation/blob/feature/windows-focused-target-support-20261209/docs/english-letters.md)
- [数字与算式转写](https://github.com/armyja/LocalDictation/blob/feature/windows-focused-target-support-20261209/docs/numbers.md)
