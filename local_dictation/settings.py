"""Annotated configuration and atomic, comment-preserving edits."""

import json
import os
from pathlib import Path
from tempfile import NamedTemporaryFile
import tomllib


DEFAULT_HOTKEY = "MOUSE5"
DEFAULT_RECORDING_INDICATOR_OPACITY = 0.70
MIN_RECORDING_INDICATOR_OPACITY = 0.30
MAX_RECORDING_INDICATOR_OPACITY = 1.00
DEFAULTS = f'''# LocalDictation 本地设置。用 UTF-8 保存，修改在空闲时自动加载。
# 字符串放在双引号内；行首的 # 是注释。示例行去掉 # 后才会生效。

# 普通听写键。GUI 支持 MOUSE4、MOUSE5、F1–F12 和 right ctrl。
hotkey = "{DEFAULT_HOTKEY}"
# true：录音时在鼠标附近显示半透明提示动画；false：不显示。
recording_indicator = true
# 录音提示图标的不透明度，范围 0.30–1.00；默认 0.70（即 30% 透明）。
recording_indicator_opacity = {DEFAULT_RECORDING_INDICATOR_OPACITY:.2f}
# hold：按住说话、松开结束；toggle：按一下开始、再按一下结束。
dictation_mode = "hold"
# 开关听写模式下，连续静音达到设定时长后自动结束；默认关闭。
toggle_silence_auto_stop = false
# 自动结束静音阈值，范围 800–10000 毫秒；默认 1200 毫秒。
toggle_silence_ms = 1200
# 选中错词后按此键；默认留空关闭，改为定稿候选条与手改自动学候选。可设为如 "F9"。
correct_hotkey = ""
# true：原生接口读不到选区时，可临时复制文字并恢复系统剪贴板。
selection_clipboard = true
# 按住它说模板口令。留空会关闭此键。启用前应在 [snippets] 中添加模板。
snippet_hotkey = ""

# true：使用原生输入框的附近文字挑选本场热词；false：关闭上下文加权。
context_hotwords = false
# true：保存主动确认的纠错并应用个人词库；false：暂停读写个人词库。
learning_enabled = true
# 仅在前文出现时加权的候选。示例：["马龙", "Local Dictation"]。
context_terms = []
# 每次都尝试加权的词。示例：["马龙"]。生僻字若不在词表中，请设置纠错。
hotwords = []
# 热词强度，范围 0.1–5。提高可能造成同音词误识别。
hotword_score = 1.5
# true：规范中文标点附近的空格并在定稿时补句号。
final_punctuation = true
# 数字转写：off 保留汉字；arabic 转成阿拉伯数字；math 另外把加减乘除、等号也转成 + - × ÷ =。
number_style = "math"
# 中文里被拆开的英文单字母：off 不动；known 只拼缩写表里的词（H T M L → HTML）；always 一律拼接。
join_letters = "known"
# true：把剩余空格分开的连续大写单字母也拼起来（X Y Z → XYZ）；false：只按上面的缩写表处理。
join_spaced_uppercase = false
# 追加进缩写表的词，例如 ["KVM", "GitHub"]。
letter_words = []
# true：把缩写表交给解码器，让它直接输出 HTML，而不是先拆成单字母再拼。
letter_hotwords = true

# 松手后继续采音，取回设备尚未交付的最后一点声音。
# 低于这个按住毫秒数算短句，会额外保留一段真实尾音；0 关闭短句补录。
short_hold_ms = 1500
# 短句松手后最多再录多久，最多 5000；检测到安静会提前结束。
tail_grace_ms = 800

[corrections]
# 每行写一条 "错词" = "正确词"。预览和定稿都会应用。
# "秦海洋" = "覃海洋"

[snippets]
# 每行写一条 "口令" = "展开文本"。用 \\n 表示换行。仅模板热键会触发。
# "插入日报模板" = "今日完成：\\n遇到的问题：\\n明日计划："
'''


def settings_path():
    return Path(os.environ.get("LOCALAPPDATA", Path.home() / ".config")) / "LocalDictation" / "settings.toml"


def uses_json(path):
    return path.suffix.lower() == ".json"


def read_settings(path):
    if not path.is_file():
        return {}
    text = path.read_text(encoding="utf-8-sig")
    return json.loads(text) if uses_json(path) else tomllib.loads(text)


def initialize_settings(path):
    if path.exists():
        return
    path.parent.mkdir(parents=True, exist_ok=True)
    if uses_json(path):
        text = "{}\n"
    else:
        text = DEFAULTS
        if path.name == "settings.toml" and (legacy := path.with_suffix(".json")).is_file():
            import tomlkit

            old = read_settings(legacy)
            if not isinstance(old, dict):
                raise ValueError("旧 settings.json 必须包含 JSON 对象")
            document = tomlkit.parse(DEFAULTS)
            for key in document:
                if key not in old:
                    continue
                if key in ("corrections", "snippets") and isinstance(old[key], dict):
                    for source, target in old[key].items():
                        document[key][source] = target
                else:
                    document[key] = old[key]
            text = tomlkit.dumps(document)
    try:
        with path.open("x", encoding="utf-8", newline="\n") as file:
            file.write(text)
    except FileExistsError:
        pass


def save_hotkey(path, key, field="hotkey"):
    if uses_json(path):
        document = read_settings(path)
        document[field] = key
        text = json.dumps(document, ensure_ascii=False, indent=2) + "\n"
    else:
        import tomlkit

        initialize_settings(path)
        document = tomlkit.parse(path.read_text(encoding="utf-8-sig"))
        document[field] = key
        text = tomlkit.dumps(document)
    _replace_settings(path, text)


def save_boolean_setting(path, key, value):
    if key not in {"join_spaced_uppercase", "recording_indicator"} or not isinstance(value, bool):
        raise ValueError("不支持的布尔设置")
    if uses_json(path):
        document = read_settings(path)
        document[key] = value
        text = json.dumps(document, ensure_ascii=False, indent=2) + "\n"
    else:
        import tomlkit

        initialize_settings(path)
        document = tomlkit.parse(path.read_text(encoding="utf-8-sig"))
        document[key] = value
        text = tomlkit.dumps(document)
    _replace_settings(path, text)


def save_recording_indicator_opacity(path, opacity):
    if (type(opacity) not in (int, float) or
            not MIN_RECORDING_INDICATOR_OPACITY <= opacity <= MAX_RECORDING_INDICATOR_OPACITY):
        raise ValueError("录音提示图标不透明度必须在 30% 到 100% 之间")
    opacity = round(float(opacity), 2)
    if uses_json(path):
        document = read_settings(path)
        document["recording_indicator_opacity"] = opacity
        text = json.dumps(document, ensure_ascii=False, indent=2) + "\n"
    else:
        import tomlkit

        initialize_settings(path)
        document = tomlkit.parse(path.read_text(encoding="utf-8-sig"))
        document["recording_indicator_opacity"] = opacity
        text = tomlkit.dumps(document)
    _replace_settings(path, text)


def save_dictation_mode(path, value):
    if value not in ("hold", "toggle"):
        raise ValueError("听写模式只能是 hold 或 toggle")
    if uses_json(path):
        document = read_settings(path)
        document["dictation_mode"] = value
        text = json.dumps(document, ensure_ascii=False, indent=2) + "\n"
    else:
        import tomlkit

        initialize_settings(path)
        document = tomlkit.parse(path.read_text(encoding="utf-8-sig"))
        document["dictation_mode"] = value
        text = tomlkit.dumps(document)
    _replace_settings(path, text)


def save_toggle_silence(path, enabled, silence_ms):
    if not isinstance(enabled, bool):
        raise ValueError("静音自动结束开关必须是布尔值")
    if type(silence_ms) is not int or not 800 <= silence_ms <= 10000:
        raise ValueError("静音时长必须是 800 到 10000 毫秒之间的整数")
    if uses_json(path):
        document = read_settings(path)
        document["toggle_silence_auto_stop"] = enabled
        document["toggle_silence_ms"] = silence_ms
        text = json.dumps(document, ensure_ascii=False, indent=2) + "\n"
    else:
        import tomlkit

        initialize_settings(path)
        document = tomlkit.parse(path.read_text(encoding="utf-8-sig"))
        document["toggle_silence_auto_stop"] = enabled
        document["toggle_silence_ms"] = silence_ms
        text = tomlkit.dumps(document)
    _replace_settings(path, text)


def save_snippets(path, snippets):
    if not isinstance(snippets, dict):
        raise ValueError("语音模板必须是口令到文本的映射")
    if uses_json(path):
        document = read_settings(path)
        document["snippets"] = snippets
        text = json.dumps(document, ensure_ascii=False, indent=2) + "\n"
    else:
        import tomlkit

        initialize_settings(path)
        document = tomlkit.parse(path.read_text(encoding="utf-8-sig"))
        table = tomlkit.table()
        for trigger, body in snippets.items():
            table[trigger] = body
        document["snippets"] = table
        text = tomlkit.dumps(document)
    _replace_settings(path, text)


def clear_manual_corrections(path, *, clear_hotwords=False):
    """Remove legacy dictionary entries after importing them into SQLite."""
    if uses_json(path):
        document = read_settings(path)
        removed = len(document.get("corrections", {}))
        document["corrections"] = {}
        if clear_hotwords:
            removed += len(document.get("hotwords", []))
            document["hotwords"] = []
        text = json.dumps(document, ensure_ascii=False, indent=2) + "\n"
    else:
        import tomlkit

        initialize_settings(path)
        document = tomlkit.parse(path.read_text(encoding="utf-8-sig"))
        corrections = document.get("corrections")
        removed = len(corrections) if corrections is not None else 0
        if corrections is not None:
            for key in list(corrections):
                del corrections[key]
        if clear_hotwords:
            removed += len(document.get("hotwords", []))
            document["hotwords"] = []
        text = tomlkit.dumps(document)
    _replace_settings(path, text)
    return removed


def _replace_settings(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    file = NamedTemporaryFile(mode="w", dir=path.parent, encoding="utf-8", newline="\n", delete=False)
    temporary = Path(file.name)
    try:
        with file:
            file.write(text)
        temporary.replace(path)
    finally:
        temporary.unlink(missing_ok=True)


class SettingsWatcher:
    def __init__(self, path, *related_paths):
        self.path = path
        self.paths = (path, *related_paths)
        self.previous = self.signature()

    def signature(self):
        return tuple(self._file_signature(path) for path in self.paths)

    @staticmethod
    def _file_signature(path):
        try:
            stat = path.stat()
        except FileNotFoundError:
            return None
        return stat.st_mtime_ns, stat.st_size, stat.st_ino

    def changed(self):
        current = self.signature()
        if current == self.previous:
            return False
        self.previous = current
        return True
