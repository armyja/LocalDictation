# 离线个性化与长句稳字

## 做什么与为什么

让重复错词可以修正，前文提到的人名能参与本次解码，长句改字更稳定，常用段落能用语音口令填入。四项沿用 CPU 上的 X-ASR 和差分打字，不增加云端服务或文字浮层。

## 如何使用

```powershell
$python = '.\.venv\Scripts\python.exe'
& $python -m pip install -r requirements-windows.txt
$settings = & $python -m local_dictation config
New-Item -ItemType Directory -Force (Split-Path $settings) | Out-Null
if (-not (Test-Path $settings)) { Copy-Item .\examples\settings.json $settings }
& $python -m local_dictation --model $model live --hotkey MOUSE5 --correct-hotkey F9 --snippet-hotkey F10
```

已有 `settings.json` 时，可从示例复制所需字段到原文件。默认路径是 `%LOCALAPPDATA%\LocalDictation\settings.json`。启动时读入 JSON，可用全局 `--settings` 指定另一份文件。

| 设置 | 行为 |
| --- | --- |
| `corrections` | 错词到正确词的映射。较长规则优先，同一次输出只应用一轮。选择 F9 后先显示已知纠错，再显示附近或已配置的同音词。手动确认后才写入 JSON。 |
| `context_hotwords` | 显式开启上下文加权。读取原生 Edit 或 Rich Edit 光标前后的约 1,024 个 UTF-16 单位。按用词离光标附近文本的出现位置选出有限词表，每次重新计算。 |
| `context_terms` / `hotwords` | 前者是候选词，输入框附近出现才参与本场识别。后者始终提供给解码器。动态候选还包含附近出现的已确认正确词，以及带有「老师」「女士」等称谓的常见中文姓名。 |
| `hotword_score` | 加权强度，默认 `1.5`，可设 `0.1` 到 `5`。提高时应复测常用同音词是否被误识别。 |
| `final_punctuation` | 默认开启。预览和定稿统一处理中文标点旁的多余空格，定稿时给中文结尾补句号。可关闭。 |
| `snippets` | 口令到模板的映射。只有专用热键录音允许触发，使用去标点和空格后的完整口令匹配。未命中不写入。多行模板适用于接受换行文本的控件。 |

网页和 Electron 等自绘控件仍可差分上屏、应用纠错和使用模板。当前使用的 Win32 接口无法通用读取这类控件的选区或前文，F9 仍可手动填写。只有状态窗中的添加纠错或 F9 确认会修改词表，选区本身留给用户编辑。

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

## 怎么验证

- 运行 `& $python -m unittest discover -s tests -v`，检查规则优先级、确认保存、上下文排序、模板误触发限制和稳字去重。
- 用 `wav --partials --context '马龙老师到场'` 在 Windows CPU 上检查首字位置、解码实时率、热词计数和差分次数。再用 `--raw-previews` 把稳字等待设为零对比。`wav --snippets` 可单测整句模板匹配。
- 用记事本选中「秦海洋」按 F9，确认记住，再听写同一名字。观察中途和最终稿。最后按 F10 说「插入日报模板」，再用普通听写键说同一句，核对只有专用键会展开模板。

## 验证记录

Windows 桌面测试覆盖了纠错持久化、同音排序、独立热键和真实键盘插入多行模板。Windows CPU 用 15.365 秒合成样例回放，首个预览对应音频 1.12 秒处。明确配置的「秦海洋 → 覃海洋」在中途和最终稿均生效。「覃」在当前模型词表中缺失，解码器不能直接输出这个字。强加权测试把同一段音频中的「马龙」改为上下文指定的「马隆」，说明需要按场景校准权重。

该样例开启和关闭稳字均改写一次，最多退格两个字符。合成的连续改稿单元测试覆盖了合并与松手绕过等待，真实麦克风下的改写频率仍需用较长口述评估。

## 参考资料

- [CapsWriter-Offline](https://github.com/HaujetZhao/CapsWriter-Offline)与 [WhisPaste](https://github.com/whispaste/whispaste)提供本地词表和语音短语参考。
- [Sherpa-ONNX 热词机制](https://k2-fsa.github.io/sherpa/onnx/hotwords/index.html)说明搜索策略、分词和加权限制。 [流式 Transducer 源码](https://github.com/k2-fsa/sherpa-onnx/blob/master/sherpa-onnx/csrc/online-recognizer-transducer-impl.h)展示了每场流的热词接口。
- [Aura](https://github.com/malashkadev/aura)提供尾部差分与模板参考。 [Seed-ASR](https://bytedancespeech.github.io/seedasr_tech_report/)展示了前文人名和历史纠错作为识别上下文的产品效果。
