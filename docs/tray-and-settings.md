# 托盘、选区纠错和配置热加载

## 做什么与为什么

从托盘可查看听写状态、通过 MyGo 窗口更换听写键、打开配置文件夹、用记事本打开配置、手动添加纠错或退出。Windows 可能把图标放进任务栏的「^」折叠菜单。选中错词按 F9 时，在同一表单中显示「原词」和可编辑的「正确词」，也可从下拉候选选择。只有按「记住纠错」才写配置。

```mermaid
flowchart TD
    F[F9 捕获焦点] --> R[Windows 原生接口或 UI Automation 读取选区]
    R --> D[同一张纠错表单]
    R -->|读不到且开启备用读取| C[临时复制并恢复原剪贴板]
    C --> D
    D -->|记住纠错| T[带注释的 TOML]
    I[托盘菜单打开配置] --> T
    T -->|检测保存| V[校验配置]
    V -->|成功| N[空闲后应用至下一场听写]
    V -->|失败| L[保留上次配置并显示错误]
```

密码框不读取选区。备用读取会在触发 F9 时，通过系统复制取出选中文字，并尝试恢复原有的文本和已知富文本格式。剪贴板已含图片、文件或未知格式时保留原内容，可手动填原词。系统剪贴板历史可能记录一次临时复制，可将 `selection_clipboard` 设为 `false` 禁用备用方式。正常听写和差分上屏仍使用键盘事件。

## 配置行为

`%LOCALAPPDATA%\LocalDictation\settings.toml` 是默认配置，含每项注释和词条示例。用户定义行首用 `#` 添加注释。表单写入纠错时保留注释。旧 JSON 可显式加载，默认路径在首次启用时迁移。听写进行中继续使用本场设置，空闲后加载更新。只有改动「是否启用热词」或 `hotword_score` 需要重建模型，在后台准备；`number_style`、`join_letters`、`letter_words`、`short_hold_ms`、`tail_grace_ms`、纠错词表和模板都直接生效。

## 怎么验证

1. 启动后右键托盘图标，检查配置目录、配置文件、手动添加纠错和退出菜单。
2. 在记事本和浏览器输入框选中「秦海洋」，按 **F9**，确认原词自动显示，正确词可输入「覃海洋」。点「取消」无写入，点「记住纠错」后检查本地规则。
3. 用托盘打开配置，将 `hotkey` 改成未使用的键并保存。菜单状态显示「配置已生效」后，可以用新键听写。故意写入无效 TOML 会保留上次设置，修正后重新加载。

Windows 交互测试覆盖了托盘图标注册、纠错表单双字段、旧配置迁移、保留手写注释、错误配置回退和热键重绑。在 Chrome 测试页的文本框选中「秦海洋」时，验证了备用读取能返回原选区。

## 参考资料

- [Windows Notification Area](https://learn.microsoft.com/windows/win32/shell/notification-area)说明托盘图标的生命周期与快捷菜单。
- [UI Automation GetSelection](https://learn.microsoft.com/windows/win32/api/uiautomationclient/nf-uiautomationclient-iuiautomationtextpattern-getselection)说明可访问控件的选区读取。[剪贴板序列号](https://learn.microsoft.com/windows/win32/api/winuser/nf-winuser-getclipboardsequencenumber)用于检测临时复制。
- [TOML Kit](https://github.com/python-poetry/tomlkit)用于保留手写注释和文件风格。
