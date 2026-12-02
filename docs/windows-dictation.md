# Windows 热键与输入框预览

## 做什么与为什么

让用户用熟悉的键按住说话，并在兼容的输入框光标处看到临时文字。离线解码继续使用同一套 X-ASR 流式会话。

`--hotkey` 接受单个键。默认 F8。`ctrl` 对应两侧 Ctrl，`left ctrl` 和 `right ctrl` 可分别使用，`MOUSE4` 与 `MOUSE5` 对应 Windows 的两个标准鼠标侧键。按下开始录音，松开请求定稿。程序运行期间会拦截指定的键。鼠标驱动如果把侧键映射成键盘键，应填映射后的键名。

## 怎么做

```mermaid
flowchart TD
    K[按住所选键] --> M[本地录音与流式识别]
    M --> P[独立窗口显示结果]
    M --> E{原生输入框和光标仍匹配}
    E -->|是| I[更新原位置的预览范围]
    E -->|位置变化| P
    E -->|控件不支持原位预览| F[松手并核对焦点后发送定稿]
```

原位预览适用于带普通光标的 Unicode Win32 Edit 和受支持的 Rich Edit 控件，其中包括使用对应原生控件的记事本。程序按 UTF-16 偏移记录插入范围。每次写入前核对已读到的完整控件文字、光标位置和焦点，后续只替换听写插入的范围。移动光标、改变文字或切换焦点后，本轮停止往原输入框写，后续结果留在独立窗口。已经写入的预览会留在原处，以免在用户改过的文本上执行回滚。

当前预览通过编辑控件写入实际文字。应用可能将多次预览分别计入撤销记录。初始选中文字、超长原生文本、网页及自绘控件沿用独立窗口预览。`--preview window` 可以在任意应用中恢复这个方式。TSF 组合文本属于后续适配。

## 怎么验证

```powershell
& $python -m unittest discover -s tests -v
& $python -m local_dictation --model $model live --hotkey MOUSE5
```

1. 在记事本中输入 `前缀后缀`，把光标放在两段之间，按住鼠标侧键说两句话。应边说边在光标处看到文字更新，松手后只有一份最终稿，前后缀保留。
2. 持续说话时移动光标或切到另一个输入框。之后的更新应留在听写窗口，原框已有的文字和新框都不被这次听写覆盖。
3. 用 `--hotkey 'right ctrl'` 重新运行。右 Ctrl 负责听写，左 Ctrl 仍可做常规操作。`--hotkey ctrl` 可以用任一侧 Ctrl 听写。

Windows 自动测试覆盖了 Ctrl 和鼠标侧键事件、原生 Edit 中的 UTF-16 光标、跨进程 Rich Edit 中的换行和光标变化，以及焦点丢失时阻止写入。物理键、麦克风和具体应用的交互仍需桌面复测。

## 参考资料

- [Windows 低层鼠标钩子](https://learn.microsoft.com/windows/win32/winmsg/lowlevelmouseproc)与[鼠标侧键消息](https://learn.microsoft.com/windows/win32/inputdev/wm-xbuttondown)说明侧键的按下、松开和拦截。
- [EM_GETSEL](https://learn.microsoft.com/windows/win32/controls/em-getsel)、[EM_SETSEL](https://learn.microsoft.com/windows/win32/controls/em-setsel)和[编辑控件](https://learn.microsoft.com/windows/win32/controls/about-edit-controls)说明原生控件的选区与替换。
