# Windows x64 便携包

> 本页记录历史版本。从 [旧版目录](../legacy/README.md) 执行 Python / Go 命令。当前 Rust 版见 [Windows 听写说明](../README.md)。

## 启动

便携包以本机离线听写为默认入口。解压后直接启动桌面听写，语音服务、手机和 Mac 都不是运行依赖。

把整个 ZIP 解压到一个文件夹，打开 `LocalDictation.exe`。程序自带 Python 运行时和中英 X-ASR INT8 模型，语音在本机 CPU 处理。首次启动会打开「设置」里的听写键页。按一下鼠标侧键并保存，也可直接选择默认的 MOUSE5 或键盘备选。当前源码构建的便携包用差分键盘输入把临时稿直接打在光标处，松手定稿。托盘、F9 选区纠错、数字与缩写转写、松手补录这些默认行为与源码运行一致，配置在 `%LOCALAPPDATA%\LocalDictation\settings.toml`。

请将 `LocalDictation.exe`、`_internal`、`LocalDictationSettings.exe` 和 `model` 放在同一目录。在 PowerShell 运行下列命令可回放内置 WAV 并检查语音运行库：

```powershell
.\LocalDictation.exe --self-test
```

## 为什么这样打包

PyInstaller 将程序与 Windows x64 Python、Tk 和 PortAudio 一起冻结为目录。模型与可执行文件并排，便于核对文件和单独更新模型。程序按自身位置找模型，整包可移动到其他磁盘或含空格的目录。

## 构建与验收

安装 Go 1.27.3 或更新版本，并在仓库根目录准备 README 中的虚拟环境。把 `-ModelDir` 指向解压后的 X-ASR 模型目录。

```powershell
.\.venv\Scripts\python.exe -m pip install -r packaging\windows\requirements-build.txt
powershell -NoProfile -ExecutionPolicy Bypass -File .\packaging\windows\build.ps1 -ModelDir '.\models\<模型目录>'
```

脚本在 `dist` 生成 ZIP，解压到带空格的验证路径，并从另一个工作目录启动自测。自测覆盖 Tcl 初始化、Tk、PortAudio 和键盘库导入，以及本地 WAV 的流式预览和完整定稿。自测使用临时配置，不会改动用户的 `settings.toml`。这项自测只覆盖离线 WAV 路径。公司部署验收时，用新版 ZIP 在断网的 Windows 交互桌面启动。可以临时选 F8，用虚拟声卡从两段测试音频送入录音设备，检查流式上屏、松键定稿和切换焦点后停止写入。再导入词库，回放同一批音频比较术语与普通句，并验证撤销。实体侧键、麦克风和目标应用可分别抽查。已验证的桌面行为见 [Windows 听写交互](windows-dictation.md)，词库搬运后的公司断网实机回归仍待验证。

## 参考资料

- [PyInstaller 使用文档](https://www.pyinstaller.org/en/stable/usage.html)说明目录分发和二进制资源打包参数。
- [Sherpa-ONNX X-ASR](https://k2-fsa.github.io/sherpa/onnx/x-asr/index.html#streaming-models)提供 `480ms-punct-int8` 模型及验证样例。
- [X-ASR 上游许可证](https://github.com/Gilgamesh-J/X-ASR/blob/main/LICENSE)随 ZIP 放在 `licenses/X-ASR.txt`。

## 从家庭服务导入个人词库

手机和家庭 Windows 或 Mac 在同一局域网时，用手机浏览器打开家庭服务的 `/lexicon-transfer`，按提示下载 `localdictation-lexicon.json`。也可以从语料对照台点击「下载个人词库到手机」。文件包含热词、别名与当前纠错规则。录音、整句转写历史和服务密钥留在原电脑。见 [家庭语音服务](home-service.md)。

把文件转到公司 Windows。右键 LocalDictation 托盘图标打开「设置」，进入「数据管理」并选择「导入个人词库」。导入在本机完成，已有同键纠错优先。重复导入同一个文件不会重复计入词条或规则。若导入后还没有新的词库改动，可在同一页撤销最近一次导入。日常添加词条、别名和替换规则请用「个人词库」页面，无需直接编辑配置文件。
