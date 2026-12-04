"""Offline accuracy, generalization, false-replace, latency, and RTF regression harness (Issues #6, #10, #11)."""

from __future__ import annotations

import argparse
import json
from pathlib import Path
import resource
import statistics
import sys
from tempfile import TemporaryDirectory
from time import perf_counter
import wave

REPO_ROOT = Path(__file__).resolve().parent.parent
if str(REPO_ROOT) not in sys.path:
    sys.path.insert(0, str(REPO_ROOT))

from local_dictation import lexicon
from local_dictation.personalization import Personalization
from local_dictation.provider import XasrProvider
from local_dictation.settings import initialize_settings
from local_dictation.smart_correct import collect_contextual_candidates, disambiguate_context


def _percentile(values: list[float], pct: float) -> float:
    if not values:
        return 0.0
    ordered = sorted(values)
    idx = min(len(ordered) - 1, max(0, round((len(ordered) - 1) * pct / 100.0)))
    return float(ordered[idx])


def _seed_profile(settings_file: Path, seed_items: list[dict]) -> Personalization:
    initialize_settings(settings_file)
    profile = Personalization(settings_file)
    for item in seed_items:
        alias = str(item.get("alias", "")).strip()
        term = str(item.get("term", "")).strip()
        if not term:
            continue
        profile.remember_hotword(term, alias=alias, source="eval-seed")
        if item.get("pos_tokens"):
            lexicon.record_context_evidence(profile.lexicon_path, term, item["pos_tokens"], polarity=1)
        if item.get("neg_tokens"):
            lexicon.record_context_evidence(profile.lexicon_path, term, item["neg_tokens"], polarity=-1)
    return Personalization(settings_file)


def run_text_regression(fixture_path: Path) -> dict:
    fixture = json.loads(fixture_path.read_text(encoding="utf-8"))
    with TemporaryDirectory(prefix="localdictation-eval-") as tmp:
        base_path = Path(tmp) / "base.toml"
        initialize_settings(base_path)
        baseline = Personalization(base_path)

        learned_path = Path(tmp) / "learned.toml"
        learned = _seed_profile(learned_path, fixture.get("seed_once_hotwords", []))

        def eval_positives(profile: Personalization) -> dict:
            hits = [0] * 5
            fuzzy_hits = 0
            lat_ms: list[float] = []
            cases = fixture.get("positive_cases", [])
            for case in cases:
                sentence = case["sentence"]
                wrong = case["wrong_span"]
                expected = case["expected_term"]
                t0 = perf_counter()
                ranked = profile.suggestions_with_scores(wrong, sentence)
                terms = [item["term"] for item in ranked]
                recalled = collect_contextual_candidates(sentence, profile.contextual_aliases)
                lat_ms.append((perf_counter() - t0) * 1000)
                if any(expected in cand_terms for _, _, _, cand_terms in recalled):
                    fuzzy_hits += 1
                if expected in terms:
                    rank = terms.index(expected)
                    for k in range(rank, 5):
                        hits[k] += 1
            total = len(cases)
            return {
                "total": total,
                "top1": round(hits[0] / total, 4) if total else 0.0,
                "top3": round(hits[2] / total, 4) if total else 0.0,
                "top5": round(hits[4] / total, 4) if total else 0.0,
                "contextual_recall": round(fuzzy_hits / total, 4) if total else 0.0,
                "p50_ms": round(statistics.median(lat_ms), 2) if lat_ms else 0.0,
                "p95_ms": round(_percentile(lat_ms, 95), 2),
            }

        def eval_negatives(profile: Personalization) -> dict:
            negatives = fixture.get("negative_cases", [])
            false_replaces: list[dict] = []
            format_mismatches: list[dict] = []
            for case in negatives:
                raw = case["sentence"]
                formatted = profile.format(raw, final=True)
                out, swaps = disambiguate_context(
                    formatted,
                    profile.contextual_aliases,
                    None,
                    context_evidence=profile.context_evidence,
                    suppressed_terms=profile.suppressed_terms,
                )
                if case.get("expected_unchanged"):
                    if swaps or out.rstrip("。") != raw.rstrip("。"):
                        false_replaces.append({"id": case["id"], "in": raw, "out": out, "swaps": swaps})
                elif "expected_text" in case and out != case["expected_text"]:
                    format_mismatches.append({"id": case["id"], "expected": case["expected_text"], "got": out})
            total = len(negatives)
            return {
                "total": total,
                "false_replace_count": len(false_replaces),
                "false_replace_rate": round(len(false_replaces) / total, 4) if total else 0.0,
                "format_mismatch_count": len(format_mismatches),
                "failures": [*false_replaces, *format_mismatches],
            }

        return {
            "baseline_untrained": eval_positives(baseline),
            "personal_learned": eval_positives(learned),
            "negatives": eval_negatives(learned),
        }


def run_wav_benchmark(model_dir: Path, wav_dir: Path) -> dict:
    wavs = sorted(wav_dir.glob("*.wav"))
    if not wavs:
        return {"files": 0}
    provider = XasrProvider(model_dir, threads=2, enable_hotwords=True, hotword_score=1.5)
    rtfs: list[float] = []
    decode_ms_list: list[float] = []
    first_partial_ms_list: list[float] = []
    samples: list[dict] = []
    for wav in wavs:
        with wave.open(str(wav), "rb") as wf:
            pcm = wf.readframes(wf.getnframes())
        tr = provider.transcribe_pcm(pcm, hotwords=("Monday", "OpenCode", "Redis"))
        rtfs.append(tr.rtf)
        decode_ms_list.append(tr.decode_seconds * 1000)
        if tr.first_partial_audio_seconds is not None:
            first_partial_ms_list.append(tr.first_partial_audio_seconds * 1000)
        samples.append(
            {
                "file": wav.name,
                "audio_s": round(tr.audio_seconds, 3),
                "decode_ms": round(tr.decode_seconds * 1000, 1),
                "rtf": round(tr.rtf, 3),
            }
        )
    rss_kb = resource.getrusage(resource.RUSAGE_SELF).ru_maxrss
    rss_mb = round(rss_kb / (1024 * 1024 if sys.platform == "darwin" else 1024), 1)
    return {
        "files": len(samples),
        "rtf_p50": round(statistics.median(rtfs), 3) if rtfs else 0.0,
        "decode_p95_ms": round(_percentile(decode_ms_list, 95), 1),
        "first_partial_audio_p50_ms": round(statistics.median(first_partial_ms_list), 1)
        if first_partial_ms_list
        else None,
        "max_rss_mb": rss_mb,
        "samples": samples,
    }


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--fixture",
        type=Path,
        default=REPO_ROOT / "tests" / "fixtures" / "regression_cases.json",
    )
    parser.add_argument("--model", type=Path, default=None, help="Optional X-ASR model directory for WAV latency/RTF")
    parser.add_argument("--wav-dir", type=Path, default=None, help="Optional WAV directory (defaults to model/test_wavs)")
    parser.add_argument("--strict", action="store_true", help="Exit non-zero if false-replace > 0 or Top5 < 0.9")
    args = parser.parse_args()

    report = {"text_regression": run_text_regression(args.fixture)}
    if args.model is not None and args.model.is_dir():
        wav_dir = args.wav_dir or (args.model / "test_wavs")
        if wav_dir.is_dir():
            report["asr_benchmark"] = run_wav_benchmark(args.model, wav_dir)
    print(json.dumps(report, ensure_ascii=False, indent=2))

    if args.strict:
        neg = report["text_regression"]["negatives"]
        pos = report["text_regression"]["personal_learned"]
        if neg["false_replace_count"] > 0 or neg["format_mismatch_count"] > 0 or pos["top5"] < 0.9:
            return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
