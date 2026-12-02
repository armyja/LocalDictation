"""Package CyIME native Lua plugins into .xipk archives."""

from pathlib import Path
import re
import zipfile


def _manifest_version(manifest_path: Path) -> str:
    for line in manifest_path.read_text(encoding="utf-8").splitlines():
        match = re.match(r"^\s*version:\s*(.+?)\s*$", line)
        if match:
            return match.group(1).strip().strip("\"'")
    return "0.0.0"


def build_plugins(root: Path | None = None) -> list[Path]:
    repo = root or Path(__file__).resolve().parent.parent
    src_root = repo / "clients" / "cyime-lua"
    out_dir = repo / "dist" / "cyime-plugins"
    out_dir.mkdir(parents=True, exist_ok=True)
    built: list[Path] = []

    for plugin_dir in sorted(src_root.iterdir()):
        manifest = plugin_dir / "manifest.yaml"
        if not plugin_dir.is_dir() or not manifest.is_file():
            continue
        version = _manifest_version(manifest)
        archive = out_dir / f"{plugin_dir.name}-{version}.xipk"
        with zipfile.ZipFile(archive, "w", compression=zipfile.ZIP_DEFLATED) as zf:
            for file in sorted(plugin_dir.rglob("*")):
                if file.is_dir() or any(part.startswith(".") for part in file.relative_to(plugin_dir).parts):
                    continue
                zf.write(file, file.relative_to(plugin_dir).as_posix())
        built.append(archive)
    return built


if __name__ == "__main__":
    for path in build_plugins():
        print(path)
