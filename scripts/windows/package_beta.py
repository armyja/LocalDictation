"""Build two Windows x64 archives from this checkout and a pinned model/runtime bundle."""
from __future__ import annotations

import argparse
import hashlib
import re
import struct
import subprocess
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SEED = "LocalDictation-v0.1.0-beta.1-windows-x64"
SEED_SHA = "94d511389fee8f368333176f9476e650ce43aa207be5457035a5ee4703b1fa50"
LOCK_SHA = "0322fddbfea430532ff711aa5239db66d318cf39e002adcb0a7d77f9f4e652de"
RUST = "1.100.0"
MODEL = "sherpa-onnx-x-asr-480ms-streaming-zipformer-transducer-zh-en-punct-int8-2026-06-05"
MODELS = ["models/silero_vad.onnx"] + [
    f"models/{MODEL}/{name}"
    for name in ("bpe.model", "decoder.onnx", "encoder.int8.onnx", "joiner.int8.onnx", "tokens.txt")
]
DLLS = ("onnxruntime.dll", "onnxruntime_providers_shared.dll",
        "sherpa-onnx-c-api.dll", "sherpa-onnx-cxx-api.dll")
EXES = ("ld-windows.exe", "ld-settings.exe", "ld-replay.exe")
NOTICES = (
    "ONNX-Runtime-LICENSE.txt", "ONNX-Runtime-ThirdPartyNotices.txt",
    "sherpa-onnx-LICENSE.txt", "Rust-dependencies.txt", "Rust-library-notices.html",
    "Silero-VAD-LICENSE.txt", "X-ASR-LICENSE.txt",
)


def sha(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def version(ref: str, commit: str) -> str:
    if not re.fullmatch(r"[0-9a-f]{40}", commit):
        raise ValueError("expected full source commit")
    if ref.startswith("refs/heads/"):
        return f"snapshot-{commit[:12]}"
    if not re.fullmatch(r"refs/tags/v[0-9]+\.[0-9]+\.[0-9]+-beta\.[1-9][0-9]*", ref):
        raise ValueError("expected a branch or a vX.Y.Z-beta.N tag")
    return ref.removeprefix("refs/tags/")


def executable(path: Path) -> bytes:
    data = path.read_bytes()
    if data[:2] != b"MZ" or len(data) < 64:
        raise ValueError(f"not a PE executable: {path.name}")
    pos = struct.unpack_from("<I", data, 60)[0]
    if data[pos:pos + 6] != b"PE\0\0\x64\x86":
        raise ValueError(f"expected x64: {path.name}")
    return data


def check_notices() -> None:
    # The reviewed notices cover this dependency graph and compiler only.
    lock = (ROOT / "Cargo.lock").read_text(encoding="utf-8").encode()
    rust = subprocess.check_output(["rustc", "-V"], text=True).split()[1]
    if sha(lock) != LOCK_SHA or rust != RUST:
        raise ValueError("refresh dependency and standard library notices first")


def payload(seed: Path, build: Path, commit: str, label: str) -> dict[str, bytes]:
    with seed.open("rb") as handle:
        if hashlib.file_digest(handle, "sha256").hexdigest() != SEED_SHA:
            raise ValueError("unexpected model/runtime bundle checksum")
        with zipfile.ZipFile(handle) as archive:
            return assemble(archive, build, commit, label)


def assemble(archive: zipfile.ZipFile, build: Path, commit: str, label: str) -> dict[str, bytes]:
    names = [*DLLS, *MODELS, *(f"licenses/{f}" for f in NOTICES)]
    files = {name: archive.read(f"{SEED}/{name}") for name in names}
    components = archive.read(f"{SEED}/licenses/COMPONENTS.txt").decode("utf-8-sig")
    for dll in DLLS:
        if (build / dll).is_file() and (build / dll).read_bytes() != files[dll]:
            raise ValueError(f"runtime dependency changed: {dll}")
    files.update((name, executable(build / name)) for name in EXES)
    files["LICENSE.txt"] = (ROOT / "LICENSE").read_bytes()
    components = re.sub(r"/blob/[a-f0-9]{40}/", f"/blob/{commit}/", components)
    files["licenses/COMPONENTS.txt"] = components.replace("v0.1.0-beta.1", label).encode()
    return files


def manifest(files: dict[str, bytes]) -> bytes:
    return "".join(f"{sha(files[n])}  {n}\n" for n in sorted(files)).encode("ascii")


def write_zip(out: Path, files: dict[str, bytes], commit: str, label: str, light: bool) -> Path:
    flavor = "light" if light else "portable"
    name = f"LocalDictation-{label}-windows-x64-{flavor}"
    members = {n: data for n, data in files.items() if not (light and n.startswith("models/"))}
    model_note = "已含 X-ASR 与 Silero 模型。"
    if light:
        model_note = (f"此包不含模型。请从已校验的便携包复制整个 models 文件夹到程序旁，"
                      f"保留 models/{MODEL}/ 和 models/silero_vad.onnx。"
                      "也可用 --model-dir 指定 X-ASR，使用人声检测时另提供 Silero 模型。")
        key = "licenses/COMPONENTS.txt"
        members[key] = ("Model notices below are for separately supplied models.\n\n".encode()
                        + members[key].replace(b"This distribution contains the inference files from that archive.", b""))
    members["README.txt"] = (
        f"LocalDictation {label} · Windows x64 · {flavor}\n{model_note}\n"
        "校验 ZIP，解压到新目录，退出旧版，再运行 ld-windows.exe。使用 ld-settings.exe 修改听写键。\n"
        "未签名测试构建。请保留系统安全防护，核对来源与校验和。\n"
        f"https://github.com/armyja/LocalDictation/tree/{commit}\n"
        f"Rust {RUST} · x86_64-pc-windows-msvc · release · Cargo.lock SHA-256 {LOCK_SHA}\n"
        f"Runtime source {SEED}.zip SHA-256 {SEED_SHA}\n"
    ).encode("utf-8-sig")
    members["SHA256SUMS.txt"] = manifest(members)
    path = out / (name + ".zip")
    with zipfile.ZipFile(path, "x") as archive:
        for item in sorted(members):
            archive.writestr(zipfile.ZipInfo(f"{name}/{item}"), members[item], zipfile.ZIP_DEFLATED)
    with zipfile.ZipFile(path) as archive:
        if archive.namelist() != [f"{name}/{item}" for item in sorted(members)]:
            raise ValueError("unexpected archive member")
        for item, data in members.items():
            if archive.read(f"{name}/{item}") != data:
                raise ValueError(f"archive mismatch: {item}")
    with path.open("rb") as handle:
        digest = hashlib.file_digest(handle, "sha256").hexdigest()
    path.with_suffix(".zip.sha256").write_bytes(f"{digest}  {path.name}\n".encode("ascii"))
    print(digest, path.name)
    return path


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--build", required=True, type=Path)
    parser.add_argument("--seed", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--ref", required=True)
    args = parser.parse_args()
    commit = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip()
    label = version(args.ref, commit)
    if args.ref.startswith("refs/tags/"):
        tagged = subprocess.check_output(["git", "rev-parse", args.ref + "^{commit}"], cwd=ROOT, text=True)
        if tagged.strip() != commit:
            raise ValueError("tag and checkout differ")
    check_notices()
    files = payload(args.seed, args.build, commit, label)
    args.out.mkdir(parents=True, exist_ok=True)
    if any(args.out.iterdir()):
        raise ValueError("choose a new output directory")
    for light in (True, False):
        write_zip(args.out, files, commit, label, light)


if __name__ == "__main__":
    main()
