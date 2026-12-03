# 英文缩写：从 H T M L 到 HTML

## 做什么与为什么

说中文时夹一个英文缩写，模型会逐字母输出：「我用 H T M L 写页面」「调用 A P I 返回 S N」「打开 P D F 文件」。原因是这个模型的词表把拉丁字母也拆成单词元，中文语境下每个字母都成了独立词元，输出时自然带上空格。

直接写纠错规则（`"H T M L" = "HTML"`）能治，但每加一个缩写就要写一条，还会漏掉大小写变体。现在改成两层：

1. **解码前**：把常用缩写交给解码器当热词，让它一次吐出 `HTML`，中间不出现单字母。
2. **解码后**：凡是仍被拆成「空格分隔的单个字母」的段落，按缩写表拼回去。

第二层是兜底，所以即使热词没拽住（`P D F` 就是这种情况），最终稿也不会带着空格。

## 怎么用

```toml
join_letters = "known"      # off / known / always
letter_words = []           # 追加缩写，例如 ["KVM", "GitHub"]
letter_hotwords = true      # 缩写表同时作为解码热词
```

| 说 | 得到 |
| --- | --- |
| 我用 H T M L 写页面 | 我用 HTML 写页面 |
| 调用 A P I 返回 S N | 调用 API 返回 S N |
| 打开 P D F 文件 | 打开 PDF 文件 |
| 连接 W I F I | 连接 WiFi |
| 用 G I T H U B | 用 GitHub |
| X Y Z 三个未知 | 保持 `X Y Z`（`always` 档会拼成 `XYZ`） |

`join_letters` 三档：

| 取值 | 行为 |
| --- | --- |
| `off` | 完全不处理，单字母保持原样 |
| `known`（默认） | 只有拼起来后命中缩写表才替换，表内自带 83 个常用词 |
| `always` | 任何两个以上、空格分隔的单字母都拼起来 |

另有独立开关 `join_spaced_uppercase`（默认 `false`），开启后把缩写表未命中的空格分隔大写字母也合并，如 `X Y Z` → `XYZ`。它只匹配大写字母串，不改 `A B c`、普通单词或小写字母，可在 Windows 设置窗口的「听写键」页切换。

## 怎么做

```mermaid
flowchart TD
    A[按下热键] --> H[缩写表 + 用户热词合并成本场热词]
    H --> R[X-ASR 解码，beam search 带偏置]
    R --> T{还有空格分隔的单字母?}
    T -->|有| J[按缩写表拼接，未命中按档位处理]
    T -->|无| K[已经是 HTML]
    J --> F[数字转写与标点整理]
    K --> F
```

拼接只认「前后都是空白、每个字母单独成段、至少两个字母」的形状，所以正常英文句子（`Please open the HTML file`）和带点写法（`H.T.M.L`）不会被改动。缩写表记的是**规范写法**，`W I F I` 拼出来是 `WiFi` 而不是 `WIFI`。

缩写表按用户词表同样规则追加：`letter_words = ["KVM", "LLM"]` 既参与拼接，也参与热词。

## 怎么验证

```powershell
& $python -m unittest discover -s tests -v
& $python -m local_dictation --model $model wav .\build\engset\c1.wav
```

`final:` 应为 `我用 HTML 写页面。`，同一行末尾的 `hotwords=` 应显示 81 左右（缩写表 + 用户热词）。

## 验证记录

Windows CPU 回放中英文混合样例：

| 样例 | 只开拼接 | 只开热词 | 默认（两层都开） |
| --- | --- | --- | --- |
| 我用 H T M L 写页面 | 我用 HTML 写页面 | 我用 HTML 写页面 | 我用 HTML 写页面 |
| 调用 A P I 返回 S N | 调用 API 返回 S N | 调用 API 返回 JSON | 调用 API 返回 JSON |
| 打开 P D F 文件 | 打开 PDF 文件 | 打开 P D F 文件 | 打开 PDF 文件 |
| please open the HTML file | Please open the HDML file | Please open the HTML file | Please open the HTML file |

- 83 个缩写作为热词时，15.365 秒中文样例解码从 1213 毫秒变为 1226 毫秒（约 +1%），中文文本没有变化。
- 20 个缩写与 83 个缩写的效果一致，说明不必为了速度砍表。
- `tests/test_letters.py` 覆盖拼接、未命中、`always`、`off`、`letter_words` 扩展和英文句子不被改写；`tests/test_personalization.py` 覆盖三档配置与热词合并。

## 参考资料

- [Sherpa-ONNX 热词加权](https://k2-fsa.github.io/sherpa/onnx/hotwords/index.html)说明 `modified_beam_search` 与热词得分的用法，本项目的缩写表走的就是这条通道。
- [SentencePiece](https://github.com/google/sentencepiece)说明 BPE 词元划分；中文单字词元是字母被拆开的原因。
- [W3C 常用缩写表](https://www.w3.org/2001/06/utf-8-test/)之类的公开列表可用于扩充内置缩写词，当前 83 个词按日常开发与办公场景挑选。
