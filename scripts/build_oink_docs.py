"""Generate OINK Hugo doc pages directly from canonical Markdown under docs/."""

from __future__ import annotations

from dataclasses import dataclass
from pathlib import Path
import re


@dataclass(frozen=True)
class DocSpec:
    source: str
    slug: str
    weight: int
    link_title: str = ""


DOCS: tuple[DocSpec, ...] = (
    DocSpec("docs/design-decisions.md", "design-decisions", 10, "顶层设计与权衡"),
    DocSpec("docs/architecture.md", "architecture", 20, "系统架构"),
    DocSpec("docs/home-service.md", "home-service", 30, "家庭语音服务"),
    DocSpec("clients/cyime-lua/README.md", "cyime-lua", 35, "手机 CyIME 接入"),
    DocSpec("docs/windows-portable.md", "windows-portable", 40, "Windows 便携包"),
    DocSpec("docs/windows-dictation.md", "windows-dictation", 50, "Windows 听写交互"),
    DocSpec("docs/offline-personalization.md", "offline-personalization", 60, "离线个性化与稳字"),
    DocSpec("docs/mobile-first-roadmap.md", "mobile-first-roadmap", 70, "手机优先路线图"),
    DocSpec("docs/mouse-first.md", "mouse-first", 80, "产品路线图"),
    DocSpec("docs/tray-and-settings.md", "tray-and-settings", 90, "托盘与设置界面"),
    DocSpec("docs/english-letters.md", "english-letters", 100, "英文缩写"),
    DocSpec("docs/numbers.md", "numbers", 110, "数字与算式转写"),
)

_LINK_RE = re.compile(r"\[([^\]]+)\]\(([^)]+)\)")
_REPO_BLOB = "https://github.com/armyja/LocalDictation/blob/mouse-first"


def _extract_title_and_description(raw: str, fallback_title: str) -> tuple[str, str, str]:
    lines = raw.splitlines()
    title = fallback_title
    body_start = 0
    for idx, line in enumerate(lines):
        stripped = line.strip()
        if stripped.startswith("# "):
            title = stripped[2:].strip()
            body_start = idx + 1
            break
    body_lines = lines[body_start:]
    description = ""
    for line in body_lines:
        stripped = line.strip()
        if not stripped or stripped.startswith(("#", "```", "|", "-", "*", "![", "<")):
            continue
        cleaned = re.sub(r"^>\s*", "", stripped)
        cleaned = re.sub(r"\[([^\]]+)\]\([^)]+\)", r"\1", cleaned)
        cleaned = cleaned.replace("`", "").replace("**", "").strip()
        if len(cleaned) >= 8:
            description = cleaned[:140]
            break
    return title, description, "\n".join(body_lines).lstrip("\n")


def _slug_for_target(target_path: Path, repo_root: Path, doc_map: dict[Path, str]) -> str | None:
    resolved = target_path.resolve()
    return doc_map.get(resolved)


def _rewrite_links(body: str, src_path: Path, repo_root: Path, doc_map: dict[Path, str]) -> str:
    def replace(match: re.Match[str]) -> str:
        label, url = match.group(1), match.group(2).strip()
        if url.startswith(("http://", "https://", "mailto:", "#", "{{<")):
            return match.group(0)
        path_part, _, frag = url.partition("#")
        target = (src_path.parent / path_part).resolve() if path_part else src_path.resolve()
        slug = _slug_for_target(target, repo_root, doc_map)
        if slug:
            suffix = f"#{frag}" if frag else ""
            return f"[{label}]({{{{< relref \"{slug}{suffix}\" >}}}})"
        try:
            rel = target.relative_to(repo_root.resolve()).as_posix()
        except ValueError:
            return match.group(0)
        suffix = f"#{frag}" if frag else ""
        return f"[{label}]({_REPO_BLOB}/{rel}{suffix})"

    return _LINK_RE.sub(replace, body)


def build_site_docs(repo_root: Path) -> list[Path]:
    out_dir = repo_root / "site" / "content" / "docs"
    out_dir.mkdir(parents=True, exist_ok=True)
    for old in out_dir.glob("*.md"):
        if old.name != "_index.md":
            old.unlink()

    doc_map = {(repo_root / spec.source).resolve(): f"docs/{spec.slug}" for spec in DOCS}
    written: list[Path] = []
    for spec in DOCS:
        src = repo_root / spec.source
        raw = src.read_text(encoding="utf-8")
        title, description, body = _extract_title_and_description(raw, spec.link_title or spec.slug)
        rewritten = _rewrite_links(body, src, repo_root, doc_map)
        link_title = spec.link_title or title
        esc = lambda s: s.replace('"', '\\"')
        front = (
            "---\n"
            f'title: "{esc(title)}"\n'
            f'linkTitle: "{esc(link_title)}"\n'
            f'description: "{esc(description)}"\n'
            f"weight: {spec.weight}\n"
            "---\n\n"
        )
        dest = out_dir / f"{spec.slug}.md"
        dest.write_text(front + rewritten, encoding="utf-8")
        written.append(dest)
    return written


def main() -> int:
    repo_root = Path(__file__).resolve().parent.parent
    files = build_site_docs(repo_root)
    print(f"Synced {len(files)} OINK docs into site/content/docs/")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
