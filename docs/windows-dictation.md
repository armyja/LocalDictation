# Windows 热键与差分打字

## 做什么与为什么

让流式识别的临时稿直接出现在最终接收文字的输入框。Windows 的 `SendInput` 将 Unicode 和退格送入前台输入队列，因此同一条路径可以覆盖传统文本框和支持该输入的网页、自绘编辑器。运行状态可从 Windows 托盘图标查看。

## 怎么做

```mermaid
flowchart TD
    K[按住设定键] --> R[本地麦克风与 X-ASR]
    R --> D[比较当前稿与上次已打的文字]
    D --> G{焦点与输入位置仍有效}
    G -->|是| I[保留公共前缀，退格旧尾部，打入新尾部]
    G -->|否| X[停止本轮上屏]
    I -->|松手| F[用同一逻辑定稿]
```

例如「我去北经」修订为「我去北京。」时，发一个退格，再打「京。」。相同的最终稿不会重复打字。发送时逐项核对已入队事件，部分发送失败后停止本轮。对可能需要多个退格才能安全删除的复杂 Unicode，保留已经打出的文字。键盘路径不依赖剪贴板。

在普通原生 Edit 和兼容的 Rich Edit 中，程序还会读回文字和选区。对于网页与自绘控件，程序能检测焦点变化、键盘操作和鼠标点击，但无法普遍读回控件执行了什么操作。如果页面通过代码移动光标、截断输入或重排文本，即使窗口句柄相同，也可能影响后续差分。UIPI 可能阻止给更高权限的应用注入，部分输入框会过滤 Unicode 键盘事件。这些情况由应用和系统决定。

`--hotkey` 接受单键，默认 F8。`ctrl` 对应两侧 Ctrl，`left ctrl` 和 `right ctrl` 可分别使用。`MOUSE4` 和 `MOUSE5` 对应两个标准鼠标侧键。程序运行时会接管所选键。保留左 Ctrl 快捷键时可选 `right ctrl`。鼠标驱动把侧键映射成键盘键时，填写映射后的键名。

## 怎么验证

```powershell
& $python -m unittest discover -s tests -v
& $python -m local_dictation --model $model live --hotkey MOUSE5
```

1. 在记事本与浏览器输入框里分别输入「前缀后缀」，把光标放在中间。按住侧键说话，应看到中文直接打进去，松手后只留下定稿，原前后文字保留。
2. 说话时点击同一页面的另一个输入框、按方向键，或切到另一个应用。本轮应停止上屏，已经打出的文字保留在原处。
3. 改用 `--hotkey 'right ctrl'` 重测。Windows 交互测试可先设 `$env:LOCAL_DICTATION_TEST_INPUT='1'`，再运行单元测试。测试会短暂聚焦自建原生输入框和 Tk 自绘控件，以验证真实 `SendInput` 事件。

## 参考资料

- [Aura 的 `diff_and_type` 上屏逻辑](https://github.com/malashkadev/aura/blob/main/src-tauri/src/lib.rs)和[键盘模拟层](https://github.com/malashkadev/aura/blob/main/src-tauri/src/keyboard_simulator.rs)展示了流式稿和已打文字的差分、退格与 Unicode 输入。
- [WhisperDictation](https://github.com/RauschIT/WhisperDictation#readme)记录了 Windows 项目用 Unicode `SendInput` 上屏的另一种实践。
- [Microsoft SendInput](https://learn.microsoft.com/windows/win32/api/winuser/nf-winuser-sendinput)和 [KEYBDINPUT](https://learn.microsoft.com/windows/win32/api/winuser/ns-winuser-keybdinput)说明事件入队、UIPI 权限限制和 `VK_PACKET` 的处理方式。
- [Microsoft 低层鼠标钩子](https://learn.microsoft.com/windows/win32/winmsg/lowlevelmouseproc)和[鼠标侧键消息](https://learn.microsoft.com/windows/win32/inputdev/wm-xbuttondown)说明鼠标侧键映射。
