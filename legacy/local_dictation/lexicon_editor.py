"""Local requests from the Windows MyGo personal dictionary."""

import re
from unicodedata import category

from . import letters, lexicon
from .personalization import Personalization
from .settings import clear_manual_corrections


def _group(rules, entries, term):
    automatic = sorted(alias for alias, target in rules.items() if target == term)
    entry = entries.get(term)
    if not automatic and (entry is None or entry[1]):
        return None
    aliases = entry[0] if entry and not entry[1] else []
    candidates = sorted(set(aliases) - set(automatic) - {term, ""})
    return {"term": term, "automatic": automatic, "candidates": candidates}


def _valid(value):
    return (0 < len(value) <= 64 and
            not any(category(char) in {"Cc", "Cs"} for char in value))


def _lines(text, *, preserve_edges=False):
    values = []
    for line in text.splitlines():
        if not line.strip():
            continue
        value = line if preserve_edges else line.strip()
        if value not in values:
            values.append(value)
    return values


class LexiconEditor:
    def __init__(self, settings_path):
        self.settings_path = settings_path
        self.path = lexicon.lexicon_path(settings_path)

    def groups(self):
        rules = lexicon.load_corrections(self.path)
        manual = {wrong: right for wrong, right in Personalization(self.settings_path).manual_corrections.items()
                  if wrong not in rules}
        rules = {**manual, **rules}
        entries = {entry["term"]: (entry["aliases"], entry["disabled"])
                   for entry in lexicon.list_entries(self.path)}
        terms = sorted(set(entries) | set(rules.values()), key=lambda term: (term.casefold(), term))
        groups = []
        for term in terms:
            group = _group(rules, entries, term)
            if group is not None:
                group["configured"] = sorted(alias for alias, target in manual.items() if target == term)
                group["abbreviations"] = [alias for alias in group["automatic"]
                                          if letters.abbreviation_pair(alias, term)]
                groups.append(group)
        return groups

    def request(self, request):
        profile = Personalization(self.settings_path)
        action = request["action"]
        if action == "reload":
            return {"groups": self.groups()}
        if action == "migrate_config":
            manual = profile.manual_corrections
            learned = profile.learned
            configured_hotwords = profile.hotwords
            migrated = 0
            for wrong, right in manual.items():
                if wrong not in learned:
                    lexicon.confirm(self.path, wrong, right, source="settings-migration",
                                    original_text=wrong, revised_text=right)
                    migrated += 1
            existing = {entry["term"] for entry in lexicon.list_entries(self.path)}
            for term in configured_hotwords:
                if term not in existing:
                    lexicon.add_hotword(self.path, term, source="settings-migration",
                                        original_text=term, revised_text=term)
                    migrated += 1
            removed = clear_manual_corrections(self.settings_path, clear_hotwords=True)
            return {"groups": self.groups(),
                    "message": f"已统一 {migrated} 条配置词条到个人词库（清除配置项 {removed} 条）"}
        if action == "preview" and not request.get("term", "").strip():
            return self._preview(profile, request["text"])
        if action not in ("save", "preview"):
            raise ValueError("无法识别词库操作。")
        if not profile.learning_enabled:
            raise ValueError("本地学习已暂停，请先在设置中开启。")

        term = request["term"].strip()
        previous = request.get("previous")
        if previous is not None:
            previous = {key: previous[key] for key in ("term", "automatic", "candidates")}
        if not _valid(term):
            raise ValueError("正确写法不能为空，最多 64 字。")
        old_automatic = previous["automatic"] if previous else []
        old_candidates = previous["candidates"] if previous else []
        registered = [alias for alias in old_automatic if letters.abbreviation_pair(alias, term)]
        if request.get("abbreviation"):
            if not re.fullmatch(r"[A-Za-z]{2,32}", term):
                raise ValueError("缩写请填写 2–32 个英文字母，如 MA 或 MAVE。")
            if previous is None:
                # A new abbreviation can share a term with existing vocabulary.
                previous = next((group for group in self.groups() if group["term"] == term), None)
                if previous is not None:
                    previous.pop("abbreviations")
                    old_automatic = previous["automatic"]
                    old_candidates = previous["candidates"]
                    registered = [alias for alias in old_automatic if letters.abbreviation_pair(alias, term)]
            automatic = [alias for alias in old_automatic if alias not in registered]
            candidates = old_candidates
            if not request.get("remove"):
                spaced = " ".join(term)
                automatic.append(spaced)
                candidates = [alias for alias in candidates if alias != spaced]
        else:
            # Alias whitespace is literal. A user may intentionally map a surrounded token
            # such as " 杠 " to punctuation, so do not trim the line after filtering blanks.
            automatic = _lines(request["automatic"], preserve_edges=True)
            candidates = _lines(request["candidates"], preserve_edges=True)
            if request.get("remove"):
                automatic, candidates = [], []
            for alias in automatic:
                if letters.abbreviation_pair(alias, term):
                    raise ValueError("逐字母合并请在「缩写」中添加。")
            automatic += registered

        if set(automatic) & set(candidates):
            raise ValueError("同一个变体只能放在一个分组。")
        if not all(_valid(alias) and alias != term for alias in (*automatic, *candidates)):
            raise ValueError("变体须与正确写法不同，每行最多 64 字。")
        if any(len(alias) == 1 and alias not in old_automatic for alias in automatic):
            raise ValueError("单字变体请放入「只作候选」，以免整句误改。")

        new_aliases = set((*automatic, *candidates)) - set((*old_automatic, *old_candidates))
        new_aliases.update(set(automatic) - set(old_automatic))
        for alias in new_aliases:
            for configured, target in profile.manual_corrections.items():
                if configured == alias or (letters.abbreviation_pair(alias, term) and
                        letters.abbreviation_pair(configured, target) and target.casefold() == term.casefold()):
                    raise ValueError(f"「{configured} → {target}」由配置文件管理。")

        def conflicts(rules, entries, _, aliases):
            owners = {(alias, owner) for owner, (items, disabled) in entries.items()
                      if not disabled and owner != term for alias in items if alias in new_aliases}
            adding_abbreviation = any(letters.abbreviation_pair(alias, term) for alias in new_aliases)
            owners.update((alias, owner) for alias, owner in rules.items()
                          if owner != term and (alias in new_aliases or
                             (adding_abbreviation and letters.abbreviation_pair(alias, owner)
                              and term.casefold() == owner.casefold())))
            return sorted(owners)

        if action == "preview":
            rules = {alias: owner for alias, owner in profile.learned.items() if owner != term}
            rules.update((alias, term) for alias in automatic)
            profile._set_corrections(rules)
            return self._preview(profile, request["text"])

        if not automatic and not candidates and previous is None and not request.get("abbreviation"):
            raise ValueError("请至少添加一个识别变体。")
        remove = bool(request.get("remove") and not automatic and not candidates)
        conflicts_found = lexicon.edit_term(
            self.path, term, automatic, candidates, previous=previous,
            move=request.get("move"), remove=remove, read_group=_group, find_conflicts=conflicts,
        )
        if conflicts_found:
            return {"conflicts": conflicts_found}
        return {"groups": self.groups(), "message": "已移除" if request.get("remove") else "已保存"}

    @staticmethod
    def _preview(profile, text):
        if len(text) > 1000:
            raise ValueError("试句最多 1000 字。")
        matches = []
        output = profile.format(text, final=True, on_match=lambda a, b: matches.append(f"{a} → {b}"))
        return {"preview": output, "matches": list(dict.fromkeys(matches))}
