#!/usr/bin/env python3
"""Run 3-way ASCEND code-switching ASR benchmark and paced streaming latency check."""

from __future__ import annotations

import argparse
from collections import deque
import json
from pathlib import Path
import re
import resource
import statistics
import sys
from tempfile import TemporaryDirectory
from time import perf_counter

REPO_ROOT = Path(__file__).resolve().parent.parent
if str(REPO_ROOT) not in sys.path:
    sys.path.insert(0, str(REPO_ROOT))

from local_dictation.eval_metrics import aggregate_mer, classify_code_switch, score_mer, transcribe_paced
from local_dictation.personalization import Personalization
from local_dictation.provider import XasrProvider, decode_wav_bytes
from local_dictation.settings import initialize_settings
from local_dictation.smart_correct import disambiguate_context

DEFAULT_MANIFEST = Path("/Volumes/Untitled/localdictation-bench/ascend/manifest.jsonl")
DEFAULT_MODEL = (
    REPO_ROOT / "models" / "sherpa-onnx-x-asr-480ms-streaming-zipformer-transducer-zh-en-punct-int8-2026-06-05"
)


def _percentile(values: list[float], pct: float) -> float:
    if not values:
        return 0.0
    ordered = sorted(values)
    idx = min(len(ordered) - 1, max(0, round((len(ordered) - 1) * pct / 100.0)))
    return float(ordered[idx])


def _load_manifest(path: Path, *, limit: int = 0, subset: str = "") -> list[dict]:
    rows: list[dict] = []
    with path.open("r", encoding="utf-8") as fh:
        for line in fh:
            line = line.strip()
            if not line:
                continue
            item = json.loads(line)
            lang = item.get("language") or classify_code_switch(item.get("transcription", ""))
            if subset and lang != subset:
                continue
            rows.append(item)
            if limit > 0 and len(rows) >= limit:
                break
    return rows


def _load_cache(cache_path: Path) -> dict[str, dict]:
    if not cache_path.is_file():
        return {}
    mapping: dict[str, dict] = {}
    with cache_path.open("r", encoding="utf-8") as fh:
        for line in fh:
            line = line.strip()
            if not line:
                continue
            row = json.loads(line)
            mapping[str(row["id"])] = row
    return mapping


def _make_profile(tmp_dir: Path, *, enable_numbers: bool = True) -> Personalization:
    settings_file = tmp_dir / "settings.toml"
    initialize_settings(settings_file)
    if not enable_numbers:
        raw = settings_file.read_text(encoding="utf-8")
        if "number_style" in raw:
            raw = re.sub(r'number_style\s*=\s*"[^"]+"', 'number_style = "off"', raw)
        else:
            raw += '\nnumber_style = "off"\n'
        settings_file.write_text(raw, encoding="utf-8")
    return Personalization(settings_file)


def run_benchmark(
    manifest_path: Path,
    model_dir: Path,
    out_jsonl: Path,
    *,
    cache_jsonl: Path | None = None,
    use_cache: bool = False,
    limit: int = 0,
    subset: str = "",
    paced_sample: int = 0,
    threads: int = 2,
    exclude_unk: bool = True,
) -> dict:
    rows = _load_manifest(manifest_path, limit=limit, subset=subset)
    if not rows:
        raise SystemExit(f"No rows loaded from {manifest_path}")

    wav_root = manifest_path.parent
    cached = _load_cache(cache_jsonl) if (use_cache and cache_jsonl is not None) else {}
    provider_raw = None
    provider_hw = None
    if not use_cache or len(cached) < len(rows):
        provider_raw = XasrProvider(model_dir, threads=threads, enable_hotwords=False)
        provider_hw = XasrProvider(model_dir, threads=threads, enable_hotwords=True, hotword_score=1.5)

    out_jsonl.parent.mkdir(parents=True, exist_ok=True)
    raw_recs: list[dict] = []
    hw_recs: list[dict] = []
    l2_text_only_recs: list[dict] = []
    l2_recs: list[dict] = []
    l3_recs: list[dict] = []
    decode_raw_ms: list[float] = []
    decode_hw_ms: list[float] = []
    l2_ms_list: list[float] = []
    l3_ms_list: list[float] = []
    rtfs_raw: list[float] = []
    rtfs_hw: list[float] = []
    audio_total_s = 0.0
    hw_changed = 0
    l2_helped = 0
    l2_hurt = 0
    l2_changed = 0
    l3_changed = 0
    skipped_unk = 0
    worst_examples: list[dict] = []
    cache_rows: list[dict] = []

    with TemporaryDirectory(prefix="localdictation-ascend-") as tmp:
        profile = _make_profile(Path(tmp), enable_numbers=True)
        text_only_dir = Path(tmp) / "text_only"
        text_only_dir.mkdir(parents=True, exist_ok=True)
        profile_text_only = _make_profile(text_only_dir, enable_numbers=False)
        rolling_by_session: dict[int, deque[str]] = {}
        hotwords = profile.session_terms("")

        with out_jsonl.open("w", encoding="utf-8") as out_f:
            for item in rows:
                utt_id = str(item["id"])
                ref = str(item.get("transcription", "")).strip()
                if exclude_unk and ("[UNK]" in ref or "<UNK>" in ref):
                    skipped_unk += 1
                    continue
                lang = str(item.get("language") or classify_code_switch(ref))
                session_id = int(item.get("session_id") or 0)
                rolling = rolling_by_session.setdefault(session_id, deque(maxlen=5))

                c_row = cached.get(utt_id)
                if c_row is not None:
                    raw_no_hw = str(c_row["raw_xasr"])
                    raw_with_hw = str(c_row["raw_xasr_hw"])
                    d_raw_ms = float(c_row["decode_raw_ms"])
                    d_hw_ms = float(c_row["decode_hw_ms"])
                    duration = float(c_row["duration_s"])
                    rtf_raw = float(c_row["rtf_raw"])
                    rtf_hw = float(c_row["rtf_hw"])
                else:
                    assert provider_raw is not None and provider_hw is not None
                    pcm, duration = decode_wav_bytes((wav_root / item["wav"]).read_bytes())
                    tr_raw = provider_raw.transcribe_pcm(pcm)
                    tr_hw = provider_hw.transcribe_pcm(pcm, hotwords=hotwords)
                    raw_no_hw = tr_raw.text.strip()
                    raw_with_hw = tr_hw.text.strip()
                    d_raw_ms = round(tr_raw.decode_seconds * 1000, 2)
                    d_hw_ms = round(tr_hw.decode_seconds * 1000, 2)
                    rtf_raw = round(tr_raw.rtf, 4)
                    rtf_hw = round(tr_hw.rtf, 4)

                cache_rows.append(
                    {
                        "id": utt_id,
                        "language": lang,
                        "session_id": session_id,
                        "duration_s": round(duration, 4),
                        "ref": ref,
                        "raw_xasr": raw_no_hw,
                        "raw_xasr_hw": raw_with_hw,
                        "decode_raw_ms": d_raw_ms,
                        "decode_hw_ms": d_hw_ms,
                        "rtf_raw": rtf_raw,
                        "rtf_hw": rtf_hw,
                    }
                )

                decode_raw_ms.append(d_raw_ms)
                decode_hw_ms.append(d_hw_ms)
                rtfs_raw.append(rtf_raw)
                rtfs_hw.append(rtf_hw)
                audio_total_s += duration
                if raw_with_hw != raw_no_hw:
                    hw_changed += 1

                # 2) L2 Deterministic formatting (text-only vs full math/numbers)
                l2_text_only = profile_text_only.format(raw_with_hw, final=True)
                t_l2 = perf_counter()
                l2_text = profile.format(raw_with_hw, final=True)
                l2_ms = (perf_counter() - t_l2) * 1000
                l2_ms_list.append(l2_ms)

                # 3) L3 Contextual reranking
                t_l3 = perf_counter()
                l3_text, swaps = disambiguate_context(
                    l2_text,
                    profile.contextual_aliases,
                    None,
                    rolling_context=tuple(rolling),
                    scene_hint="",
                    context_evidence=profile.context_evidence,
                    suppressed_terms=profile.suppressed_terms,
                )
                l3_ms = (perf_counter() - t_l3) * 1000
                l3_ms_list.append(l3_ms)
                if l3_text.strip():
                    rolling.append(l3_text.strip())

                e_raw = score_mer(ref, raw_no_hw)
                e_hw = score_mer(ref, raw_with_hw)
                e_l2_text = score_mer(ref, l2_text_only)
                e_l2 = score_mer(ref, l2_text)
                e_l3 = score_mer(ref, l3_text)

                if l2_text.rstrip("。") != raw_with_hw.rstrip("。"):
                    l2_changed += 1
                    if e_l2.edits < e_hw.edits:
                        l2_helped += 1
                    elif e_l2.edits > e_hw.edits:
                        l2_hurt += 1
                if swaps:
                    l3_changed += 1

                base_meta = {"subset": lang, "ref": ref}
                raw_recs.append(
                    {**base_meta, "subs": e_raw.subs, "dels": e_raw.dels, "ins": e_raw.ins, "ref_len": e_raw.ref_len}
                )
                hw_recs.append(
                    {**base_meta, "subs": e_hw.subs, "dels": e_hw.dels, "ins": e_hw.ins, "ref_len": e_hw.ref_len}
                )
                l2_text_only_recs.append(
                    {
                        **base_meta,
                        "subs": e_l2_text.subs,
                        "dels": e_l2_text.dels,
                        "ins": e_l2_text.ins,
                        "ref_len": e_l2_text.ref_len,
                    }
                )
                l2_recs.append(
                    {**base_meta, "subs": e_l2.subs, "dels": e_l2.dels, "ins": e_l2.ins, "ref_len": e_l2.ref_len}
                )
                l3_recs.append(
                    {**base_meta, "subs": e_l3.subs, "dels": e_l3.dels, "ins": e_l3.ins, "ref_len": e_l3.ref_len}
                )

                rec_out = {
                    "id": utt_id,
                    "language": lang,
                    "duration_s": round(duration, 3),
                    "ref": ref,
                    "raw_xasr": raw_no_hw,
                    "raw_xasr_hw": raw_with_hw,
                    "l2_format": l2_text,
                    "l3_out": l3_text,
                    "swaps": swaps,
                    "mer_raw": round(e_raw.mer, 4),
                    "mer_l2": round(e_l2.mer, 4),
                    "mer_l3": round(e_l3.mer, 4),
                    "edits_raw": e_raw.edits,
                    "edits_hw": e_hw.edits,
                    "edits_l2": e_l2.edits,
                    "decode_raw_ms": d_raw_ms,
                    "decode_hw_ms": d_hw_ms,
                }
                out_f.write(json.dumps(rec_out, ensure_ascii=False) + "\n")
                if e_l2.edits > e_raw.edits or (lang == "mixed" and e_l2.mer >= 0.35):
                    worst_examples.append(rec_out)

    if cache_jsonl is not None and not use_cache:
        cache_jsonl.parent.mkdir(parents=True, exist_ok=True)
        with cache_jsonl.open("w", encoding="utf-8") as cf:
            for crow in cache_rows:
                cf.write(json.dumps(crow, ensure_ascii=False) + "\n")

    paced_report = None
    if paced_sample > 0:
        if provider_hw is None:
            provider_hw = XasrProvider(model_dir, threads=threads, enable_hotwords=True, hotword_score=1.5)
        with TemporaryDirectory(prefix="localdictation-paced-") as tmp2:
            hw = _make_profile(Path(tmp2)).session_terms("")
        sample_rows = [
            r for r in rows if r.get("language") == "mixed" and "[UNK]" not in str(r.get("transcription", ""))
        ][:paced_sample]
        if len(sample_rows) < paced_sample:
            seen_ids = {r["id"] for r in sample_rows}
            sample_rows.extend(r for r in rows if r["id"] not in seen_ids)
            sample_rows = sample_rows[:paced_sample]
        fp_wall: list[float] = []
        rel_wall: list[float] = []
        for item in sample_rows:
            pcm, _ = decode_wav_bytes((wav_root / item["wav"]).read_bytes())
            pt = transcribe_paced(provider_hw, pcm, hotwords=hw, chunk_bytes=1280, pacing=1.0)
            if pt.first_partial_wall_ms is not None:
                fp_wall.append(pt.first_partial_wall_ms)
            rel_wall.append(pt.final_after_release_ms)
        paced_report = {
            "utterances": len(sample_rows),
            "first_partial_wall_p50_ms": round(statistics.median(fp_wall), 1) if fp_wall else None,
            "first_partial_wall_p95_ms": round(_percentile(fp_wall, 95), 1) if fp_wall else None,
            "final_after_release_p50_ms": round(statistics.median(rel_wall), 1) if rel_wall else None,
            "final_after_release_p95_ms": round(_percentile(rel_wall, 95), 1) if rel_wall else None,
        }

    rss_kb = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
    rss_mb = round(rss_kb / (1024 * 1024 if sys.platform == "darwin" else 1024), 1)

    return {
        "dataset": str(manifest_path),
        "utterances": len(raw_recs),
        "skipped_unk": skipped_unk,
        "audio_total_s": round(audio_total_s, 1),
        "groups": {
            "1_raw_xasr": aggregate_mer(raw_recs),
            "2a_l1_hotwords": aggregate_mer(hw_recs),
            "2b_l2_text_only": aggregate_mer(l2_text_only_recs),
            "3_l2_current": aggregate_mer(l2_recs),
            "4_l3_personalized": aggregate_mer(l3_recs),
        },
        "hotword_diff_count": hw_changed,
        "l2_diff_impact": {
            "changed": l2_changed,
            "helped": l2_helped,
            "hurt": l2_hurt,
        },
        "l3_swaps": l3_changed,
        "latency": {
            "rtf_raw_p50": round(statistics.median(rtfs_raw), 3) if rtfs_raw else 0.0,
            "rtf_hw_p50": round(statistics.median(rtfs_hw), 3) if rtfs_hw else 0.0,
            "decode_raw_p95_ms": round(_percentile(decode_raw_ms, 95), 1),
            "decode_hw_p95_ms": round(_percentile(decode_hw_ms, 95), 1),
            "l2_p95_ms": round(_percentile(l2_ms_list, 95), 3),
            "l3_p95_ms": round(_percentile(l3_ms_list, 95), 3),
            "max_rss_mb": rss_mb,
        },
        "paced_streaming": paced_report,
        "out_jsonl": str(out_jsonl),
        "top_hurt_or_mixed_failures": sorted(
            worst_examples, key=lambda x: (-(x["edits_l2"] - x["edits_raw"]), -x["mer_l2"])
        )[:15],
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--manifest", type=Path, default=DEFAULT_MANIFEST)
    parser.add_argument("--model", type=Path, default=DEFAULT_MODEL)
    parser.add_argument(
        "--out-jsonl",
        type=Path,
        default=Path("/Volumes/Untitled/localdictation-bench/ascend/results-full.jsonl"),
    )
    parser.add_argument(
        "--cache-jsonl",
        type=Path,
        default=Path("/Volumes/Untitled/localdictation-bench/ascend/asr-cache.jsonl"),
    )
    parser.add_argument("--from-cache", action="store_true")
    parser.add_argument("--limit", type=int, default=0)
    parser.add_argument("--subset", default="", choices=["", "zh", "en", "mixed"])
    parser.add_argument("--paced-sample", type=int, default=12)
    parser.add_argument("--threads", type=int, default=2)
    parser.add_argument("--include-unk", action="store_true")
    args = parser.parse_args()
    summary = run_benchmark(
        args.manifest,
        args.model,
        args.out_jsonl,
        cache_jsonl=args.cache_jsonl,
        use_cache=args.from_cache,
        limit=args.limit,
        subset=args.subset,
        paced_sample=args.paced_sample,
        threads=args.threads,
        exclude_unk=not args.include_unk,
    )
    print(json.dumps(summary, ensure_ascii=False, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
