# Rust rewrite P1 replay baseline

The pinned replay inputs are listed in [inputs.json](inputs.json). Model files and the
four upstream sample WAVs stay outside Git; SHA-256 and WAV format metadata make the
inputs checkable without publishing large model/audio assets.

## Current baseline

[python-macos-2.0.3.json](python-macos-2.0.3.json) is a supplemental development
baseline captured on 2026-12-08. It is **not** the Windows acceptance baseline:
the Mac virtual environment has `sherpa-onnx 2.0.3`, while
`requirements-windows.txt` pins Python `sherpa-onnx 1.13.8`.

The four WAV replay measured `RTF p50 = 0.052`, `decode p95 = 605.3 ms`, and
`max RSS = 479 MB`. The 18 learned text candidates reached Top-5 1.0; the 17
negative/format cases had zero false replacements and zero format mismatches.
These numbers are reference measurements, not a cross-machine comparison.

## Windows acceptance run

The Rust CLI must be built and run on Windows x64 against the exact model and WAV
hashes in `inputs.json`. Capture final raw text, partial events, decode duration,
first partial timing, and peak memory as machine-readable JSON. Keep the Python
1.13.8 baseline separate from any Rust result; if the Windows baseline uses another
installed runtime, record its actual version rather than assuming the requirement
file matches it.

Do not commit model weights, audio, personal recordings, or local lexicon data.
