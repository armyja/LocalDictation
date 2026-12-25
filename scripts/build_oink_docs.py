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
    link_title: str
    description: str


DOCS: tuple[DocSpec, ...] = (
    DocSpec(
        "README.md", "start", 10, "安装与快速开始",
        "从下载 Windows 便携包到在记事本写出第一句话，了解模型、听写键和退出方式。",
    ),
    DocSpec(
        "docs/rust-features.md", "features", 15, "功能总览",
        "用三个小练习试用数字转换、免按住听写和个人词库，再了解模板、纠错与可选的本地润色。",
    ),
    DocSpec(
        "docs/windows-personal-dictation.md", "personal", 20, "个人词库与停顿",
        "把反复识别错的专名加入词库，检查学习结果，并按自己的说话习惯调整停录时机。",
    ),
    DocSpec(
        "docs/rust-configuration.md", "configuration", 25, "配置与快捷键",
        "按使用场景查找开关、默认值和验证方法，也可以直接查阅配置文件示例与命令行参数。",
    ),
    DocSpec(
        "docs/windows-compatibility.md", "compatibility", 30, "应用兼容性与隐私",
        "查看不同输入框的验证情况，了解目标变化时如何停止写入，以及哪些数据会保存在电脑上。",
    ),
    DocSpec(
        "docs/windows-speech-repair.md", "repair", 35, "改口与试算",
        "了解停顿时如何预先计算、继续说话时如何取消，以及怎样验证改口整理没有改变原意。",
    ),
    DocSpec(
        "docs/rust-architecture.md", "architecture", 40, "技术架构",
        "沿着一段语音从采集到写入的路径，查看 Rust 模块分工、线程之间的交互和关键源码。",
    ),
    DocSpec(
        "docs/rust-asr-tunnel.md", "service", 50, "本机服务与隧道",
        "让其他客户端连接本机识别服务，或通过 SSH 隧道从另一台设备使用它。",
    ),
    DocSpec(
        "docs/rust-dictation-benchmarks.md", "benchmarks", 60, "识别回放与评测",
        "用相同的录音比较首字、定稿和热词表现，区分模拟交付与真实输入框中的结果。",
    ),
    DocSpec(
        "docs/rust-windows-packaging.md", "packaging", 70, "构建与校验",
        "从 Rust 源码构建 Windows x64 便携包，检查依赖、模型与校验清单。",
    ),
    DocSpec(
        "docs/windows-settings-tasklist.md", "development", 80, "开发清单",
        "跟踪 Beta.1 之后的设置界面和桌面功能改动，查看每项任务的验证方式与限制。",
    ),
)

_LINK_RE = re.compile(r"\[([^\]]+)\]\(([^)]+)\)")
_REPO_BLOB = "https://github.com/armyja/LocalDictation/blob/main"


def _extract_title_and_body(raw: str, fallback_title: str) -> tuple[str, str]:
    heading = re.search(r"^# ([^\n]+)", raw, re.MULTILINE)
    if not heading:
        return fallback_title, raw
    return heading[1].strip(), raw[heading.end():].lstrip("\n")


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
        public = (repo_root / "site" / "static").resolve()
        if target.is_relative_to(public):
            return f"[{label}]({target.relative_to(public).as_posix()})"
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
        title, body = _extract_title_and_body(raw, spec.link_title)
        rewritten = _rewrite_links(body, src, repo_root, doc_map)
        esc = lambda s: s.replace('"', '\\"')
        front = (
            "---\n"
            f'title: "{esc(title)}"\n'
            f'linkTitle: "{esc(spec.link_title)}"\n'
            f'description: "{esc(spec.description)}"\n'
            f"weight: {spec.weight}\n"
            # OINK should edit the tracked source, not the generated Hugo copy.
            "params:\n"
            "  path_base_for_github_subdir:\n"
            "    from: '^content/docs/[^/]+[.]md$'\n"
            f'    to: "{esc(spec.source)}"\n'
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
