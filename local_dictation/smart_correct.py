"""Search-grounded and optional LLM-assisted correction without manual typing."""

from dataclasses import dataclass
import html
import json
import os
from pathlib import Path
import re
import ssl
from typing import Callable
from urllib.error import HTTPError, URLError
from urllib.parse import urlencode
from urllib.request import Request, urlopen

from .phonetic import PhoneticIndex, han_pinyin


_TAG_RE = re.compile(r"<[^>]+>")
_HAN_RUN = re.compile(r"[\u3400-\u9fff]{2,12}")
_STOP_ANCHORS = frozenset("老师先生女士同学大家我们你们他们这个那个其实因为所以如果但是虽然现在已经没有问题")


@dataclass(frozen=True)
class SmartCorrectionCandidate:
    revised: str
    wrong_span: str
    right_span: str
    reason: str
    score: float


@dataclass(frozen=True)
class LlmConfig:
    base_url: str = ""
    api_key: str = ""
    model: str = ""
    provider: str = "auto"
    enable_google_search: bool = True
    timeout_seconds: float = 15.0

    @property
    def resolved_provider(self) -> str:
        explicit = self.provider.strip().lower()
        if explicit in ("gemini", "openai", "opencode-go", "opencode-zen"):
            return explicit
        url = self.base_url.strip().lower()
        model = self.model.strip().lower()
        if "generativelanguage.googleapis.com" in url or model.startswith("gemini-"):
            return "gemini"
        if "opencode.ai/zen/go" in url:
            return "opencode-go"
        if "opencode.ai/zen" in url:
            return "opencode-zen"
        if self.api_key.strip().startswith("AIza") and not url:
            return "gemini"
        return "openai"

    @property
    def resolved_base_url(self) -> str:
        url = self.base_url.strip().rstrip("/")
        if url:
            return url
        prov = self.resolved_provider
        if prov == "gemini":
            return "https://generativelanguage.googleapis.com/v1beta"
        if prov == "opencode-go":
            return "https://opencode.ai/zen/go/v1"
        if prov == "opencode-zen":
            return "https://opencode.ai/zen/v1"
        return ""

    @property
    def resolved_model(self) -> str:
        model = self.model.strip()
        if model:
            return model
        prov = self.resolved_provider
        if prov == "gemini":
            return "gemini-2.5-flash-lite"
        if prov == "opencode-zen":
            return "deepseek-v4.1-flash-free"
        if prov == "opencode-go":
            return "deepseek-v4.1-flash"
        return ""

    @property
    def enabled(self) -> bool:
        return bool(self.api_key.strip() and self.resolved_base_url and self.resolved_model)


def _ssl_context() -> ssl.SSLContext:
    cafile = os.environ.get("SSL_CERT_FILE")
    if not cafile:
        try:
            import certifi

            cafile = certifi.where()
        except ImportError:
            cafile = "/etc/ssl/cert.pem" if Path("/etc/ssl/cert.pem").is_file() else None
    return ssl.create_default_context(cafile=cafile) if cafile else ssl.create_default_context()


def extract_context_queries(text: str, hint: str = "") -> list[str]:
    """Build search queries from sentence context without relying on the suspected misspelled word."""
    combined = f"{text} {hint}".strip()
    runs = _HAN_RUN.findall(combined)
    anchors: list[str] = []
    # Split long runs around common connector words so "中国足球小将" is isolated from "董鹿老师是".
    for run in runs:
        for part in re.split(r"[的是了在和与把被给让向从到为]", run):
            part = part.strip()
            if len(part) >= 3 and part not in _STOP_ANCHORS and not part.endswith(("老师", "先生", "女士")):
                anchors.append(part)
    # Longest context anchor first (e.g. "中国足球小将"), plus combined trimmed query.
    anchors = sorted(dict.fromkeys(anchors), key=lambda s: (-len(s), s))
    queries = anchors[:2]
    if hint.strip() and hint.strip() not in queries:
        queries.insert(0, hint.strip())
    if not queries and text.strip():
        queries.append(text.strip()[:40])
    return queries[:3]


def search_wikipedia(query: str, *, lang: str = "zh", limit: int = 5, timeout: float = 6.0) -> list[dict]:
    """Query Wikipedia MediaWiki search API (no CAPTCHA, structured JSON)."""
    if not query.strip():
        return []
    url = f"https://{lang}.wikipedia.org/w/api.php?" + urlencode({
        "action": "query",
        "list": "search",
        "srsearch": query.strip(),
        "format": "json",
        "utf8": 1,
        "srlimit": limit,
    })
    request = Request(url, headers={"User-Agent": "LocalDictation/0.1 (personal-speech-gateway)"})
    try:
        with urlopen(request, timeout=timeout, context=_ssl_context()) as response:
            payload = json.loads(response.read().decode("utf-8"))
    except (HTTPError, URLError, OSError, ValueError):
        return []
    items = payload.get("query", {}).get("search", [])
    results = []
    for item in items:
        title = str(item.get("title", "")).strip()
        snippet = html.unescape(_TAG_RE.sub("", str(item.get("snippet", "")))).strip()
        if title:
            results.append({"title": title, "snippet": snippet})
    return results


def _is_gb2312(text: str) -> bool:
    try:
        text.encode("gb2312")
        return True
    except UnicodeEncodeError:
        return False


def _candidate_entities_from_search(results: list[dict]) -> tuple[str, ...]:
    entities: list[str] = []
    for item in results:
        title = item.get("title", "").strip()
        # Strip Wikipedia disambiguation suffix like "董路 (足球评论员)".
        clean_title = re.sub(r"\s*[（(].*[)）]\s*\Z", "", title).strip()
        if 2 <= len(clean_title) <= 24:
            entities.append(clean_title)
        snippet = item.get("snippet", "")
        for token in re.findall(r"[\u3400-\u9fff]{2,6}|[A-Za-z][A-Za-z0-9.-]{1,23}(?:\s+[A-Za-z0-9.-]{1,15})?", snippet):
            entities.append(token.strip())
    return tuple(dict.fromkeys(entities))


def _build_correction_prompt(
    original: str,
    hint: str,
    search_results: list[dict],
    phonetic_candidates: list[dict],
) -> str:
    context_lines = [f"- {r['title']}: {r['snippet'][:120]}" for r in search_results[:6]]
    phonetic_lines = [f"- {c['wrong']} -> {c['right']} ({c['score']:.2f})" for c in phonetic_candidates[:6]]
    return (
        "你是中文与双语技术术语语音输入法纠错助手。根据语音识别原句、可选补充提示、联网检索摘要与音近候选，"
        "纠正其中的同音错别字（尤其是人名、地名、机构名）以及英文开发/产品专有名词（如 Redis、IDEA、OpenCode、Claude Code、Gemini）。"
        "保留原句语序与其余内容，给出最多 3 个最可能结果。\n"
        '只返回严格 JSON 数组，不要多余解释：[{"revised": "...", "wrong": "...", "right": "...", "reason": "..."}]。\n'
        f"原句：{original}\n"
        + (f"用户补充说明：{hint}\n" if hint else "")
        + ("联网百科摘要：\n" + "\n".join(context_lines) + "\n" if context_lines else "")
        + ("音近候选：\n" + "\n".join(phonetic_lines) + "\n" if phonetic_lines else "")
    )


def _parse_json_candidates(content: str) -> list[dict]:
    match = re.search(r"\[.*\]", content, re.S)
    parsed = json.loads(match.group(0) if match else content)
    return parsed if isinstance(parsed, list) else []


def _call_gemini_llm(cfg: LlmConfig, prompt: str) -> list[dict]:
    base = cfg.resolved_base_url.rstrip("/")
    model = cfg.resolved_model
    endpoint = f"{base}/models/{model}:generateContent"
    payload: dict = {
        "contents": [{"parts": [{"text": prompt}]}],
        "generationConfig": {"temperature": 0.1},
    }
    if cfg.enable_google_search:
        payload["tools"] = [{"google_search": {}}]
    req = Request(
        endpoint,
        data=json.dumps(payload, ensure_ascii=False).encode("utf-8"),
        headers={
            "Content-Type": "application/json",
            "x-goog-api-key": cfg.api_key.strip(),
            "User-Agent": "LocalDictation/0.2",
        },
        method="POST",
    )
    try:
        with urlopen(req, timeout=cfg.timeout_seconds, context=_ssl_context()) as resp:
            data = json.loads(resp.read().decode("utf-8"))
        parts = data.get("candidates", [{}])[0].get("content", {}).get("parts", [])
        content = "".join(str(p.get("text", "")) for p in parts if isinstance(p, dict))
        return _parse_json_candidates(content)
    except Exception:
        return []


def _call_openai_llm(cfg: LlmConfig, prompt: str) -> list[dict]:
    clean = cfg.resolved_base_url.rstrip("/")
    endpoint = clean if clean.endswith("/chat/completions") else f"{clean}/chat/completions"
    headers = {
        "Content-Type": "application/json",
        "Authorization": f"Bearer {cfg.api_key.strip()}",
        "User-Agent": "opencode/latest/client" if "opencode.ai" in clean else "LocalDictation/0.2",
    }
    if "opencode.ai" in clean:
        headers["x-opencode-client"] = "cli"
    body = json.dumps(
        {
            "model": cfg.resolved_model,
            "temperature": 0.1,
            "messages": [{"role": "user", "content": prompt}],
        },
        ensure_ascii=False,
    ).encode("utf-8")
    req = Request(endpoint, data=body, headers=headers, method="POST")
    try:
        with urlopen(req, timeout=cfg.timeout_seconds, context=_ssl_context()) as resp:
            data = json.loads(resp.read().decode("utf-8"))
        content = data["choices"][0]["message"]["content"]
        return _parse_json_candidates(content)
    except Exception:
        return []


def _call_configured_llm(
    cfg: LlmConfig,
    original: str,
    hint: str,
    search_results: list[dict],
    phonetic_candidates: list[dict],
) -> list[dict]:
    prompt = _build_correction_prompt(original, hint, search_results, phonetic_candidates)
    if cfg.resolved_provider == "gemini":
        return _call_gemini_llm(cfg, prompt)
    return _call_openai_llm(cfg, prompt)


def smart_correct(
    original: str,
    *,
    hint: str = "",
    phonetic_index: PhoneticIndex | None = None,
    llm_config: LlmConfig | None = None,
    search_fn: Callable[[str], list[dict]] | None = None,
) -> dict:
    """Return zero-typing correction candidates backed by phonetic retrieval, Wikipedia search, and optional LLM."""
    original = original.strip()
    hint = hint.strip()
    if not original:
        return {"original": "", "candidates": [], "search_hits": []}

    index = phonetic_index or PhoneticIndex()
    queries = extract_context_queries(original, hint=hint)
    searcher = search_fn or (lambda q: search_wikipedia(q, lang="zh", limit=5))

    search_results: list[dict] = []
    seen_titles: set[str] = set()
    for q in queries:
        for item in searcher(q):
            title = item.get("title", "")
            if title and title not in seen_titles:
                seen_titles.add(title)
                search_results.append(item)

    # Also query English Wikipedia when hint or original hints at an English term.
    if search_fn is None and not search_results and re.search(r"[A-Za-z]", original + hint):
        for q in queries[:1]:
            for item in search_wikipedia(q, lang="en", limit=3):
                title = item.get("title", "")
                if title and title not in seen_titles:
                    seen_titles.add(title)
                    search_results.append(item)

    search_entities = _candidate_entities_from_search(search_results)
    # Require near-exact pinyin match when replacing Chinese-to-Chinese via search entities.
    hits = index.scan_sentence(original, candidate_terms=search_entities, min_score=0.78, limit=8)

    candidates: list[SmartCorrectionCandidate] = []
    seen_revised: set[str] = set()
    search_entity_set = set(search_entities)

    for hit in hits:
        if hit.wrong_span not in original or hit.wrong_span == hit.replacement:
            continue
        # Skip Traditional-Chinese Wikipedia titles (e.g. "足球小將", "克勞德") when input is Simplified.
        if hit.replacement in search_entity_set and _is_gb2312(hit.wrong_span) and not _is_gb2312(hit.replacement):
            continue
        # If replacing with a search entity (not builtin glossary), verify strong pinyin agreement.
        if hit.replacement in search_entity_set and _HAN_RUN.fullmatch(hit.replacement):
            if han_pinyin(hit.wrong_span) != han_pinyin(hit.replacement) and hit.score < 0.88:
                continue
        revised = original.replace(hit.wrong_span, hit.replacement, 1)
        if revised == original or revised in seen_revised:
            continue
        seen_revised.add(revised)
        reason = "联网关联 + 音近匹配" if hit.replacement in search_entity_set else "内置/个人音素词库"
        candidates.append(
            SmartCorrectionCandidate(
                revised=revised,
                wrong_span=hit.wrong_span,
                right_span=hit.replacement,
                reason=reason,
                score=round(hit.score + (0.2 if hit.replacement in search_entity_set else 0.0), 3),
            )
        )

    # Combine multiple high-confidence non-overlapping replacements into one top candidate (e.g. Claude Code + Redis).
    high_conf = [c for c in candidates if c.score >= 0.99 and c.wrong_span and c.right_span]
    if len(high_conf) >= 2:
        combined = original
        applied: list[SmartCorrectionCandidate] = []
        for cand in sorted(high_conf, key=lambda c: (-c.score, -len(c.wrong_span))):
            if cand.wrong_span in combined:
                combined = combined.replace(cand.wrong_span, cand.right_span, 1)
                applied.append(cand)
        if len(applied) >= 2 and combined != original and combined not in seen_revised:
            seen_revised.add(combined)
            candidates.append(
                SmartCorrectionCandidate(
                    revised=combined,
                    wrong_span=" / ".join(c.wrong_span for c in applied),
                    right_span=" / ".join(c.right_span for c in applied),
                    reason="多处术语组合纠错",
                    score=1.15,
                )
            )

    if llm_config and llm_config.enabled:
        llm_items = _call_configured_llm(
            llm_config,
            original,
            hint,
            search_results,
            [{"wrong": c.wrong_span, "right": c.right_span, "score": c.score} for c in candidates],
        )
        for item in llm_items:
            if not isinstance(item, dict):
                continue
            rev = str(item.get("revised", "")).strip()
            w = str(item.get("wrong", "")).strip()
            r = str(item.get("right", "")).strip()
            reason = str(item.get("reason", "AI 智能纠错")).strip() or "AI 智能纠错"
            if rev and rev != original and rev not in seen_revised:
                seen_revised.add(rev)
                candidates.append(
                    SmartCorrectionCandidate(
                        revised=rev,
                        wrong_span=w,
                        right_span=r,
                        reason=reason,
                        score=0.95,
                    )
                )

    candidates.sort(key=lambda c: (-c.score, len(c.revised)))
    return {
        "original": original,
        "queries": queries,
        "search_hits": [{"title": r["title"], "snippet": r["snippet"][:100]} for r in search_results[:5]],
        "candidates": [
            {
                "revised": c.revised,
                "wrong": c.wrong_span,
                "right": c.right_span,
                "reason": c.reason,
                "score": c.score,
            }
            for c in candidates[:5]
        ],
    }
