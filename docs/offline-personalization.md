# 离线个性化与长句稳字

## 做什么与为什么

让重复错词可以修正，前文提到的人名能参与本次解码，长句改字更稳定，常用段落能用语音口令填入。四项沿用 CPU 上的 X-ASR 和差分打字，不增加云端服务或文字浮层。

## 日常使用

普通使用通过 Windows 托盘「设置」完成：替换词、候选词和热词在「个人词库」页管理，短语展开在「语音模板」页管理。无需逐条编辑 TOML。

## 高级配置

```powershell
$python = '.\.venv\Scripts\python.exe'
$settings = & $python -m local_dictation config --init
& $python -m local_dictation --model $model live
```

默认配置是 `%LOCALAPPDATA%\LocalDictation\settings.toml`。旧版默认 `settings.json` 中的有效设置会在第一次初始化时迁移，原 JSON 保留。可用全局 `--settings` 指定另一份 TOML 或兼容的 JSON。命令行显式指定的热键优先于文件配置。下表供需要调整高级识别策略的用户参考；个人词条仍在 GUI 中维护。

| 设置 | 行为 |
| --- | --- |
| `hotkey` / `correct_hotkey` / `snippet_hotkey` | 普通听写、选区纠错和语音模板各自的按键。保存后在空闲时重新绑定，命令行 `--hotkey` 等参数只做临时覆盖。见 [Windows 听写交互](windows-dictation.md)。 |
| `dictation_mode` | 默认 `hold`（按住说话）；`toggle` 为按一下开始、再按一下结束。设置窗口的「听写键」页可切换。 |
| `recording_indicator` | 默认开启。录音时在鼠标附近显示点击穿透、透明背景的动画图标；设置窗口的「听写键」页可关闭。 |
| `recording_indicator_opacity` | 鼠标提示图标的不透明度，范围 `0.30–1.00`，默认 `0.70`（30% 透明）；「听写键」页可用滑块调整，保存后立即生效。 |
| `toggle_silence_auto_stop` / `toggle_silence_ms` | 仅 `toggle` 模式使用。开关默认关闭；开启后检测到说话，再连续静音达到阈值就自动定稿。时长默认 `1200` 毫秒，可设 `800–10000` 毫秒。见 [Windows 听写交互](windows-dictation.md)。 |
| `[corrections]` | 旧版原词到正确词映射。Windows 听写端首次启动会迁入 SQLite 个人词库并清空该段；此后在“个人词库”页面统一管理。 |
| `learning_enabled` | 默认开启。设为 `false` 后暂停纠错学习，听写暂时忽略个人词库，手写规则照常使用。 |
| `context_hotwords` | 显式开启上下文加权。从原生 Edit 或 Rich Edit 读光标前约 1,536、后约 512 个 UTF-16 单位，再取靠近光标的最后 1,024 个字符选词。每次按下热键时重新计算。 |
| `context_terms` / `hotwords` | `context_terms` 是候选词，输入框附近出现才参与本场识别。旧版固定 `hotwords` 会在 Windows 听写端首次启动时迁入 SQLite 个人词库；普通用户可直接在个人词库页面管理词条。动态候选还包含附近出现的已确认正确词，以及带有「老师」「女士」等称谓的常见中文姓名。每场最多 24 个词，其中由附近文字选出的最多 8 个；缩写表另算。 |
| `hotword_score` | 加权强度，默认 `1.5`，可设 `0.1` 到 `5`。提高时应复测常用同音词是否被误识别。 |
| `[snippets]` | 兼容旧配置的语音模板数据。普通用户请在 Windows 设置窗口的“语音模板”页新增、编辑和删除，不需要编辑 TOML；模板快捷键也在该页识别和保存。 |
| `final_punctuation` | 默认开启。预览和定稿统一处理中文标点旁的多余空格，定稿时给中文结尾补句号。可关闭。 |
| `join_letters` / `letter_words` / `letter_hotwords` | 中文里被拆开的英文单字母（`H T M L`）按缩写表拼回去，缩写表同时作为解码热词。规则与例子见 [英文缩写](english-letters.md)。 |
| `join_spaced_uppercase` | 默认关闭。开启后将其余空格分开的连续大写字母拼接，例如 `X Y Z` → `XYZ`；小写或混合大小写不改。Windows 设置窗口的「听写键」页可直接切换。 |
| `number_style` | 数字转写档位：`off` 保留汉字，`arabic` 转数字、百分比、地址和日期，`math`（默认）再把算式里的运算词换成符号。规则与例子见 [数字与算式转写](numbers.md)。 |
| `short_hold_ms` / `tail_grace_ms` | 低于 `short_hold_ms`（默认 `1500` 毫秒）的按住算短句，松手后会继续采音最多 `tail_grace_ms`（默认 `800`）毫秒，检测到安静会提前结束。长句只等 `160` 毫秒取回设备已录下的帧。见 [Windows 听写交互](windows-dictation.md)。 |
| `snippets` | 口令到模板的映射。只有专用热键录音允许触发，使用去标点和空格后的完整口令匹配。未命中不写入。多行模板适用于接受换行文本的控件。 |

网页和 Electron 等自绘控件仍可差分上屏、应用纠错和使用模板。F9 会先尝试读取 Win32 或 UI Automation 选区，无法读取时可通过系统复制获取。上下文热词仍使用可以直接读取附近文字的原生控件。F9 或托盘手动添加的表单只有在按「记住纠错」后才修改词表，当前选区本身由用户编辑。见 [托盘、选区纠错和热加载](tray-and-settings.md)。

## 怎么做

```mermaid
flowchart TD
    W[可读取的目标上下文] --> H[本场热词候选]
    C[本地设置与已确认词表] --> H
    H --> R[X-ASR CPU 解码]
    R -->|普通听写| P[纠错规则与尾部稳定]
    P --> D[差分打字]
    R -->|模板热键定稿| S[整句口令精确匹配]
    S --> D
    E[选词或手动填写] --> F[同音候选与用户确认]
    F --> C
```

启用加权时使用 `modified_beam_search`。先把中文切成单字，再把中英词转换为模型 BPE 词元。该版本 X-ASR 用带词首标记的中文单字词元，例如 `▁马` 与 `▁龙`。词元不在该模型词表中的词由显式纠错规则兜底。未启用热词时沿用 `greedy_search`。初次开口和单纯追加文字立即更新。需要回退旧尾部时，最多等待 550 毫秒合并短时间内的改稿。模型已确认的端点段落继续沿用原来的累积机制，松手定稿直接应用，避免等待稳字计时。

## 个人词库

F9 选区纠错可用「记住纠错」确认词条。默认保存到配置同目录的 `settings.lexicon.sqlite3`，只记录原词、正确词和确认时间。暂停学习可随时恢复，原有词条留在本机。

例如确认「瑞迪斯 → Redis」后，下次听写可按原词纠正。选中「瑞迪思」打开纠错时，应用根据识别文字推算的拼音推荐 `Redis`。单字纠错和仅靠同音匹配得到的结果只进入候选。每场最多选 8 个符合条件的已确认热词，优先选附近出现的词，手动热词和上下文词优先占用总计 24 个词的额度。

从托盘打开 MyGo「个人词库」可添加、修改和移除词条。支持批量添加变体、单独设置缩写和试句预览，详见 [个人词库界面](tray-and-settings.md#在个人词库里编辑词汇和缩写)。源码运行也可以在 PowerShell 操作：

```powershell
& $python -m local_dictation lexicon list
& $python -m local_dictation lexicon forget '瑞迪斯'
```

`list` 输出 JSON，可用作词条导出。删除 SQLite 中的确认记录后，同一个原词如果仍有手写规则，手写规则会恢复生效。写入词库的数据来自主动确认，只保存提交的两个词和确认时间。

### 听写后的手动改字

在支持文本核对的 Windows 原生 Edit 和 Rich Edit 中，定稿后的 12 秒内，可以直接把「瑞迪斯」改成 `Redis`。保持焦点和光标在该段，稍等后右键托盘，打开「查看这次改字候选」。已有词条的同音英语音译和匹配发音的中文改字也可触发候选。三点改成四点、增加文字、删除整段或改动前后文时不会提议保存纠错。

候选只在内存保留最多一分钟，确认后才写词库。`learning_enabled = false` 会暂停这项观察。应用仅核对本轮听写所在的输入框，候选范围由定稿前保存的前后文确定。网页和自绘输入框暂不支持这条路径。

## 怎么验证

Windows CPU 的小样本回放用 6 段普通话合成音频，按同一设置依次运行未学习、已确认、撤销后三轮，并关闭英文缩写热词便于核对词库贡献。4 段术语样本各有 2 个句式，分别含「秦海洋」和「瑞迪斯」。确认后这 4 段分别输出「覃海洋」和「Redis」。2 段普通句子的输出与未学习时一致。撤销后 6 段均恢复基线。个别句子仍有模型自身的标点或代词误识别。真实用户、更多术语和更多语速仍需要测试。

- 运行 `& $python -m unittest discover -s tests -v`，检查规则优先级、确认保存、上下文排序、模板误触发限制和稳字去重。
- 用 `wav --partials --context '马龙老师到场'` 在 Windows CPU 上检查首字位置、解码实时率、热词计数和差分次数。再用 `--raw-previews` 把稳字等待设为零对比。`wav --snippets` 可单测整句模板匹配。
- 用记事本选中「秦海洋」按 F9，确认记住，再听写同一名字。观察中途和最终稿。最后按 F10 说「插入日报模板」，再用普通听写键说同一句，核对只有专用键会展开模板。
- 说「一百加三等于一百零三」「百分之七十六」「一九二点一六八点一点一」，默认配置应打出 `100+3=103`、`76%`、`192.168.1.1`。把 `number_style` 改成 `arabic` 后 `加` 会保留，改成 `off` 则全部回到汉字。

## 验证记录

Windows 桌面测试覆盖了纠错持久化、同音排序、独立热键和真实键盘插入多行模板。Windows CPU 用 15.365 秒合成样例回放，首个预览对应音频 1.12 秒处。明确配置的「秦海洋 → 覃海洋」在中途和最终稿均生效。「覃」在当前模型词表中缺失，解码器不能直接输出这个字。强加权测试把同一段音频中的「马龙」改为上下文指定的「马隆」，说明需要按场景校准权重。

该样例开启和关闭稳字均改写一次，最多退格两个字符。合成的连续改稿单元测试覆盖了合并与松手绕过等待，真实麦克风下的改写频率仍需用较长口述评估。

## 参考资料

- [CapsWriter-Offline](https://github.com/HaujetZhao/CapsWriter-Offline)与 [WhisPaste](https://github.com/whispaste/whispaste)提供本地词表和语音短语参考。
- [Sherpa-ONNX 热词机制](https://k2-fsa.github.io/sherpa/onnx/hotwords/index.html)说明搜索策略、分词和加权限制。 [流式 Transducer 源码](https://github.com/k2-fsa/sherpa-onnx/blob/master/sherpa-onnx/csrc/online-recognizer-transducer-impl.h)展示了每场流的热词接口。
- [Aura](https://github.com/malashkadev/aura)提供尾部差分与模板参考。 [Seed-ASR](https://bytedancespeech.github.io/seedasr_tech_report/)展示了前文人名和历史纠错作为识别上下文的产品效果。
