# 托盘、选区纠错和配置热加载

## 做什么与为什么

从托盘可查看听写状态、通过 MyGo 窗口更换听写键和管理个人词库，也可打开配置、手动添加纠错或退出。Windows 可能把图标放进任务栏的「^」折叠菜单。选中错词按 F9 可填写正确词或从候选选择。点击「记住纠错」会把词条存进本地 SQLite。

```mermaid
flowchart TD
    F[F9 捕获焦点] --> R[Windows 原生接口或 UI Automation 读取选区]
    R --> D[同一张纠错表单]
    R -->|读不到且开启备用读取| C[临时复制并恢复原剪贴板]
    C --> D
    D -->|记住纠错| M[个人词库 SQLite]
    M --> N
    I[托盘菜单打开配置] --> T[带注释的 TOML]
    T -->|检测保存| V[校验配置]
    V -->|成功| N[空闲后应用至下一场听写]
    V -->|失败| L[保留上次配置并显示错误]
```

密码框不读取选区。备用读取会在触发 F9 时，通过系统复制取出选中文字，并尝试恢复原有的文本和已知富文本格式。剪贴板已含图片、文件或未知格式时保留原内容，可手动填原词。系统剪贴板历史可能记录一次临时复制，可将 `selection_clipboard` 设为 `false` 禁用备用方式。正常听写和差分上屏仍使用键盘事件。

## 在个人词库里编辑词汇和缩写

右键托盘图标，打开「个人词库」。

- 在「词汇」里添加一次正确写法，例如 `Redis`，再把「瑞迪斯」「瑞迪思」「锐迪斯」每行一个粘贴到「自动替换」。放到「只作候选」的变体可在纠错时选用，不参与上屏替换。同一词条可以同时有两种变体。F9 的正确词下拉框也可以选用已有词条。
- 变体已属于另一个词条时，保存会提示冲突。可以回到编辑，也可以确认把变体移过去。旧配置文件里手写的规则仍由原配置管理。
- 在「缩写」里直接添加 `MA` 或 `VE`。例如 `M A` 会合为 `MA`，`MAS` 和 `M A S` 不会触发同一规则。整组 `M A V E` 要合为 `MAVE` 时单独添加 `MAVE`。如果识别出的是两个完整词 `MA VE`，可以在「词汇」里显式添加 `MA VE → MAVE`。
- 在「试句预览」中查看定稿结果和命中的规则。编辑页可以先试草稿，再决定是否保存。保存后会在空闲时重新加载，正常通过个人词库文件导入和导出。

## 配置行为

`%LOCALAPPDATA%\LocalDictation\settings.toml` 是默认配置，含各项注释和词条示例。旧 JSON 可显式加载，默认路径在首次启用时迁移。听写进行中使用本场设置，空闲后加载配置和个人词库变化。热词模式或强度变化时，会在后台准备解码器。[词库的暂停、查看和移除](offline-personalization.md#个人词库)

## 怎么验证

1. 启动后右键托盘图标，检查配置目录、配置文件、手动添加纠错和退出菜单。
2. 在记事本和浏览器输入框选中「秦海洋」，按 **F9**，确认原词自动显示，正确词可输入「覃海洋」。点「取消」无写入，点「记住纠错」后检查本地规则。
3. 用托盘打开配置，将 `hotkey` 改成未使用的键并保存。菜单状态显示「配置已生效」后，可以用新键听写。故意写入无效 TOML 会保留上次设置，修正后重新加载。

Windows 交互测试覆盖了托盘图标注册、纠错表单双字段、旧配置迁移、保留手写注释、错误配置回退和热键重绑。在 Chrome 测试页的文本框选中「秦海洋」时，验证了备用读取能返回原选区。

## 参考资料

- [Windows Notification Area](https://learn.microsoft.com/windows/win32/shell/notification-area)说明托盘图标的生命周期与快捷菜单。
- [UI Automation GetSelection](https://learn.microsoft.com/windows/win32/api/uiautomationclient/nf-uiautomationclient-iuiautomationtextpattern-getselection)说明可访问控件的选区读取。[剪贴板序列号](https://learn.microsoft.com/windows/win32/api/winuser/nf-winuser-getclipboardsequencenumber)用于检测临时复制。
- [TOML Kit](https://github.com/python-poetry/tomlkit)用于保留手写注释和文件风格。
