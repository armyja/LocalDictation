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
    I -->|松手| T[再读一小段真实音频]
    T --> F[补一段静音后定稿]
```

例如「我去北经」修订为「我去北京。」时，发一个退格，再打「京。」。相同的最终稿不会重复打字。发送时逐项核对已入队事件，部分发送失败后停止本轮。对可能需要多个退格才能安全删除的复杂 Unicode，保留已经打出的文字。键盘路径不依赖剪贴板。

在普通原生 Edit 和兼容的 Rich Edit 中，程序还会读回文字和选区。对于网页与自绘控件，程序能检测焦点变化、键盘操作和鼠标点击，但无法普遍读回控件执行了什么操作。如果页面通过代码移动光标、截断输入或重排文本，即使窗口句柄相同，也可能影响后续差分。UIPI 可能阻止给更高权限的应用注入，部分输入框会过滤 Unicode 键盘事件。这些情况由应用和系统决定。

听写键来自配置里的 `hotkey`，默认 `MOUSE5`，改完保存后在空闲时重新绑定。`correct_hotkey`（默认 `F9`）和 `snippet_hotkey`（默认留空）同理。`ctrl` 对应两侧 Ctrl，`left ctrl` 和 `right ctrl` 可分别使用。`MOUSE4` 和 `MOUSE5` 对应两个标准鼠标侧键。程序运行时会接管所选键。保留左 Ctrl 快捷键时可选 `right ctrl`。鼠标驱动把侧键映射成键盘键时，填写映射后的键名。便携版可从托盘的「听写键设置」直接更换并试按侧键。命令行 `--hotkey` 可临时覆盖同一项。

## 松手之后还会读多久

松手不直接关掉麦克风，而是分两段继续读真实音频：

| 情况 | 额外采音 | 结束条件 |
| --- | --- | --- |
| 长句（按住超过 `short_hold_ms`） | `160` 毫秒 | 固定，用来取回设备已录好但尚未交付的帧 |
| 短句（如只说两个字） | 最多 `tail_grace_ms`，默认 `800` 毫秒 | 连续约 `300` 毫秒安静即结束，环境噪声按本场最大音量比例判断 |

短句补录期间托盘会显示「松手太快，正在补录尾音」。定稿时另外补 `1200` 毫秒静音给模型足够的右侧上下文，这段静音是直接送入解码器的，不占用真实时间。

补录只能找回真实说过的话。如果最后一个字在松手前已经从设备缓冲区消失，或者本来就没说完，补静音也补不回来；这两种情况要靠正确说完或加纠错词表。

## 怎么验证

```powershell
& $python -m unittest discover -s tests -v
& $python -m local_dictation --model $model live
```

想临时换键就加 `--hotkey F8` 这类覆盖参数，持久修改请改配置文件里的 `hotkey`。

1. 在记事本与浏览器输入框里分别输入「前缀后缀」，把光标放在中间。按住 MOUSE5（或配置的键）说话，应看到中文直接打进去，松手后只留下定稿，原前后文字保留。
2. 说话时点击同一页面的另一个输入框、按方向键，或切到另一个应用。本轮应停止上屏，已经打出的文字保留在原处。
3. 把 `hotkey` 改成 `right ctrl` 后重测。Windows 交互测试可先设 `$env:LOCAL_DICTATION_TEST_INPUT='1'`，再运行单元测试。测试会短暂聚焦自建原生输入框和 Tk 自绘控件，以验证真实 `SendInput` 事件。
4. 快速说一个两字词（例如「新歌」）后立即松手，应稳定得到两个字；托盘短暂显示「正在补录尾音」。按住超过 1.5 秒的句子不应感觉定稿变慢。

## 重说上一段

普通听写定稿后，光标留在原输入框。按住 **Shift + 听写侧键** 重说，松开侧键时用新定稿替换上一段。重录期间原稿留在原处。静音、切换焦点、移动光标或改动原文都会保留原稿。单独按住侧键仍然开始一轮新听写。

重说目前支持能通过 Win32 核对整段文本和光标的 Unicode Edit 与 Rich Edit。浏览器、自绘编辑器和其他未知控件仍可使用普通听写。重说仅在能复核范围的控件中启用。

## Windows 兼容性与验收范围

| 输入场景 | 普通上屏 | 重说和手动改字候选 |
| --- | --- | --- |
| Win32 Unicode Edit | Windows 交互桌面通过真实 SendInput 的插入和尾部修订 | 原生控件回归验证了指定范围替换、改字候选，以及原文或范围变化时拒绝 |
| 可读的 Rich Edit | 使用原生文本和光标核对 | 按控件核对能力开放，仍需在目标办公软件实测 |
| Chrome 158、Edge 158 | 真实浏览器窗口通过上屏、切换输入框与前进键冲突回归，详见下文 | 网页输入框未开放这两项功能 |
| WPS Writer、微信、QQ | 待用已确认的空白文档或空白草稿验收 | 由控件是否可核对决定 |
| 自绘和聊天输入框 | Tk 自绘测试通过，聊天软件的联测待完成 | 目前仅对可核对范围的 Win32 原生控件开放 |

80 项 Windows 桌面回归测试通过。另外，Chrome 158.0.8127.107 和 Edge 158.0.4370.33 在独立浏览器配置和本地测试页上通过交互回归。测试经 Windows 注入 MOUSE5 事件，并将合成 WAV 以实时速度送入录音回调，由同一个离线模型解码。两款浏览器均在第一个输入框正常定稿。在下一轮预览期间按 Tab，已上屏预览停在原输入框，新输入框保持为空。同一 MOUSE5 事件在拦截前可以触发浏览器前进，听写运行后浏览器历史保持原样。

WPS Writer 12.1 的远程探测未能同时核对临时文档和输入焦点，探测在注入前停止。聊天软件的验收要用空白草稿。实体鼠标和麦克风的验收还要覆盖实际使用的浏览器、聊天软件和办公软件：

1. 按住侧键说两秒再松开，边说能看到文字，松手后定稿。
2. 说话中切到另一个输入框或窗口，新位置保持为空，原位置停止变化。
3. 浏览器退回一页后重复听写，按住和松开听写侧键都不会前进。
4. 在原生输入框定稿后用 Shift + 侧键重说，只替换上一段。聊天测试保留在草稿中。

## 参考资料

- [Aura 的 `diff_and_type` 上屏逻辑](https://github.com/malashkadev/aura/blob/main/src-tauri/src/lib.rs)和[键盘模拟层](https://github.com/malashkadev/aura/blob/main/src-tauri/src/keyboard_simulator.rs)展示了流式稿和已打文字的差分、退格与 Unicode 输入。
- [WhisperDictation](https://github.com/RauschIT/WhisperDictation#readme)记录了 Windows 项目用 Unicode `SendInput` 上屏的另一种实践。
- [Microsoft SendInput](https://learn.microsoft.com/windows/win32/api/winuser/nf-winuser-sendinput)和 [KEYBDINPUT](https://learn.microsoft.com/windows/win32/api/winuser/ns-winuser-keybdinput)说明事件入队、UIPI 权限限制和 `VK_PACKET` 的处理方式。
- [Microsoft 低层鼠标钩子](https://learn.microsoft.com/windows/win32/winmsg/lowlevelmouseproc)和[鼠标侧键消息](https://learn.microsoft.com/windows/win32/inputdev/wm-xbuttondown)说明鼠标侧键映射。
