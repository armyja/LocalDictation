"""Turn spoken Chinese numbers and operators into digits, when asked to.

The streaming model always answers in Chinese characters: ``一百零三``,
``百分之七十六``, ``一九二点一六八点一点一``. This module rewrites the shapes
that are unambiguous and leaves everything else alone; idioms such as
``千万`` and ``万一`` stay as they are.
"""

import re

_DIGITS = {"〇": 0, "零": 0, "一": 1, "二": 2, "两": 2, "三": 3, "四": 4,
           "五": 5, "六": 6, "七": 7, "八": 8, "九": 9}
_UNITS = {"十": 10, "百": 100, "千": 1000}
_SECTIONS = {"万": 10000, "亿": 100000000}

_NUMBER = "〇零一二三四五六七八九十百千万亿两"
DIGIT = "〇零一二三四五六七八九"

# 幺 and 洞 are how people read 1 and 0 into a phone or an address.
ALIASES = {"幺": "一", "洞": "零"}
_SPOKEN_DIGITS = DIGIT + "".join(ALIASES)

# Idioms that look like numbers but are words.
IDIOMS = frozenset({"千万", "万万", "万一", "一一", "两两", "十万八千", "千千万万", "一五一十"})
# A lone 十 is a number except in these fixed phrases.
SHI_FOLLOWERS = "分足成全有之美拿"
# A single digit becomes a number before these, because the noun makes it a count.
MEASURES = "号月日岁元米度倍斤克吨厘"
# Decimals: allow 一点五, but not 一点零碎 (a word follows the digits).
DECIMAL_FOLLOWERS = "倍万元米度秒分斤克吨升"
# Approximate suffixes that follow a Chinese numeral (十几秒, 一百多位, 三百来人, 十余年).
APPROX_FOLLOWERS = "几余来"
APPROX_DUO_FOLLOWERS = "个位人岁名家条件天年周月日号点小时分秒块元万千亿米度倍斤克吨升层栋套辆批台座次回遍句项门"

_CJK = re.compile(r"[\u3400-\u9fff]")

ALIASED = re.compile(rf"[{_SPOKEN_DIGITS}点]+")
# The model sometimes puts spaces between digits, as it does between letters.
SPACED = re.compile(rf"[{_SPOKEN_DIGITS}点](?:[ \t\u3000]*[{_SPOKEN_DIGITS}点])*")
PERCENT = re.compile(rf"百分之([{_NUMBER}]+(?:点[{DIGIT}]+)?)(?:[ \t]*[Pp]ercent\b)?")
YEAR = re.compile(rf"([{DIGIT}]{{4}})年")
ADDRESS = re.compile(rf"[{DIGIT}]+(?:点[{DIGIT}]+){{2,}}")
DIGIT_RUN = re.compile(rf"[{DIGIT}]{{6,}}")
CLOCK = re.compile(rf"([{_NUMBER}]+)点(?=半|钟|整)")
DECIMAL = re.compile(rf"([{_NUMBER}]+)点([{DIGIT}]+)")
NUMERAL = re.compile(rf"[{_NUMBER}]+")
MATH = re.compile(rf"([0-9]+(?:\.[0-9]+)?|[{_NUMBER}]+)\s*(加上|加|减去|减|乘以|乘|除以|除|不等于|等于)\s*"
                  rf"([0-9]+(?:\.[0-9]+)?|[{_NUMBER}]+)")
OPERATORS = {"加上": "+", "加": "+", "减去": "-", "减": "-", "乘以": "×", "乘": "×",
             "除以": "÷", "除": "÷", "不等于": "≠", "等于": "="}


def parse(text):
    """Read a Chinese numeral. Return None when it is not a well-formed number."""
    if not text:
        return None
    total = section = number = 0
    seen = False
    pending_digit = False
    for char in text:
        if char in _DIGITS:
            if char in "零〇":
                number, pending_digit = 0, False
                seen = True
                continue
            if pending_digit:
                return None  # 一九二 is a digit string, not a number
            number, pending_digit = _DIGITS[char], True
            seen = True
        elif char in _UNITS:
            if not pending_digit and not number:
                if char != "十":
                    return None  # 百八十 has no leading amount
                number = 1
            section += number * _UNITS[char]
            number, pending_digit = 0, False
            seen = True
        elif char in _SECTIONS:
            value = section + number
            if not value:
                return None
            if char == "万":
                total += value * 10000
            else:
                total = (total + value) * 100000000
            section = number = 0
            pending_digit = False
            seen = True
        else:
            return None
    return total + section + number if seen else None


def render(value, source):
    """Write the value back, keeping 亿 and 万 when that is how people write it."""
    if "亿" in source and value >= 100000000 and value % 100000000 == 0:
        return f"{value // 100000000}亿"
    if "万" in source and value < 100000000 and value % 10000 == 0 and value // 10000 >= 10:
        return f"{value // 10000}万"
    return str(value)


def digits(text):
    """Read a run of digit characters digit by digit, as in phone numbers."""
    return "".join(str(_DIGITS[char]) for char in text)


def spelled_digits(run):
    """Read 三零五 as 305. Return None for words that only look like digits."""
    if run in IDIOMS:
        return None
    if any(first == second and first not in "零〇" for first, second in zip(run, run[1:])):
        return None  # 三三两两 is not a number
    return digits(run)


def number_text(token):
    """Return an Arabic reading of a Chinese numeral or decimal, or None."""
    if "点" in token:
        whole, _, fraction = token.partition("点")
        if not fraction or any(char not in _DIGITS for char in fraction):
            return None
        value = parse(whole)
        return None if value is None else f"{render(value, whole)}.{digits(fraction)}"
    value = parse(token)
    return None if value is None else render(value, token)


def _keeps_measure(run, following):
    following = following[:1]
    if run == "十":
        return following not in SHI_FOLLOWERS
    if run in _DIGITS:
        return bool(following) and following in MEASURES
    return False


def _numeral(match, text):
    run = match[0]
    following = text[match.end():]
    if run in IDIOMS:
        return run
    if match.start() > 0 and text[match.start() - 1] == "几":
        return run  # 几十个人 stays Chinese, never 几10个人
    if following and run.endswith(("十", "百", "千", "万", "亿")):
        if following[0] in APPROX_FOLLOWERS:
            return run  # 十几秒, 二十几岁, 三百来人, 十余年
        if following[0] == "多" and (
            run == "十" or len(following) == 1 or following[1] in APPROX_DUO_FOLLOWERS
        ):
            return run  # 十多年, 一百多位, 一千多块
    if len(run) > 1 and not any(char in _UNITS or char in _SECTIONS for char in run):
        spelled = spelled_digits(run)
        if spelled is None:
            return run
        if len(run) >= 3 or run[:1] in "零〇" or run[-1:] in "零〇":
            return spelled
        return run  # 一二 and 三五 are usually words
    value = parse(run)
    if value is None:
        return run
    if len(run) == 1 and not _keeps_measure(run, following):
        return run
    return render(value, run)


def _decimal(match, text):
    left, right = match[1], match[2]
    following = text[match.end():][:1]
    if (len(left) == 1 and len(right) == 1 and _CJK.match(following)
            and following not in DECIMAL_FOLLOWERS):
        return match[0]  # 一点零碎, 一点用处
    value = parse(left)
    return match[0] if value is None else f"{render(value, left)}.{digits(right)}"


def _math(match):
    left, operator, right = match[1], match[2], match[3]
    values = []
    for token in (left, right):
        text = token if token.isdigit() or "." in token else number_text(token)
        if text is None:
            return match[0]
        values.append(text)
    return f"{values[0]}{OPERATORS[operator]}{values[1]}"


def _percent(match):
    text = "100" if match[1] == "百" else number_text(match[1])
    return f"{text}%" if text is not None else match[0]


def _tighten(match):
    run = match[0]
    if not re.search(r"[ \t\u3000]", run):
        return run
    if sum(char in _SPOKEN_DIGITS for char in run) < 3:
        return run
    return re.sub(r"[ \t\u3000]+", "", run)


def _unalias(match):
    run = match[0]
    spelled = [char for char in run if char in _SPOKEN_DIGITS]
    if len(spelled) < 2:
        return run
    if all(char in ALIASES for char in spelled) and any(a == b for a, b in zip(run, run[1:])):
        return run  # 黑洞洞, 幺幺 are words, not digits
    return "".join(ALIASES.get(char, char) for char in run)


def to_arabic(text, operators=False):
    """Rewrite spoken numbers, percentages and addresses. ``operators`` adds + - × ÷ =."""
    if not text:
        return text
    text = SPACED.sub(_tighten, text)
    text = ALIASED.sub(_unalias, text)
    text = PERCENT.sub(_percent, text)
    text = YEAR.sub(lambda match: f"{digits(match[1])}年", text)
    text = ADDRESS.sub(lambda match: ".".join(digits(part) for part in match[0].split("点")), text)
    text = DIGIT_RUN.sub(lambda match: digits(match[0]), text)
    text = CLOCK.sub(lambda match: f"{number_text(match[1])}点", text)
    text = DECIMAL.sub(lambda match: _decimal(match, text), text)
    text = NUMERAL.sub(lambda match: _numeral(match, text), text)
    if operators:
        for _ in range(8):
            replaced = MATH.sub(_math, text)
            if replaced == text:
                break
            text = replaced
    return text
