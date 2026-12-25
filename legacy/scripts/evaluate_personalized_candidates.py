#!/usr/bin/env python3
"""Measure local phonetic candidate recall with an utterance-level holdout split.

Only aggregate metrics are printed; transcripts and audio are not exported. Training
examples build an isolated temporary lexicon, so held-out corrections cannot leak in.
"""

import argparse
from collections import defaultdict
from pathlib import Path
import random
import re
import statistics
from tempfile import TemporaryDirectory
from time import perf_counter
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from local_dictation import edit_learning, utterances
from local_dictation.personalization import Personalization
from local_dictation.settings import initialize_settings, settings_path


_CLEAN = re.compile(r"[\s\.,!?;:\"'`~\-—_()（）【】\[\]{}<>《》、。，！？；：“”‘’]+")


def percentile(values, pct):
    if not values:
        return 0.0
    ordered = sorted(values)
    return ordered[min(len(ordered) - 1, round((len(ordered) - 1) * pct / 100))]


def prepare_training_profile(training_rows, path):
    initialize_settings(path)
    profile = Personalization(path)
    for row in training_rows:
        baseline = row.get("final_text") or row.get("raw_text") or ""
        teacher = row.get("revised_text") or row.get("teacher_text") or ""
        protected = set(profile.corrections) | set(profile.corrections.values())
        for alias, term in edit_learning.extract_teacher_hotwords(
            baseline, teacher, protected_terms=protected
        ):
            try:
                profile.remember_hotword(
                    term,
                    alias=alias,
                    source="offline-eval-train",
                    original_text=baseline,
                    revised_text=teacher,
                )
            except ValueError:
                pass
    return profile


def collect_pairs(rows):
    pairs = []
    for row in rows:
        baseline = row.get("final_text") or row.get("raw_text") or ""
        teacher = row.get("revised_text") or row.get("teacher_text") or ""
        clean_a = _CLEAN.sub("", baseline)
        clean_b = _CLEAN.sub("", teacher)
        if not clean_a or not clean_b or clean_a == clean_b:
            continue
        _, _, spans = edit_learning._merged_teacher_diffs(baseline, teacher)
        for i1, i2, j1, j2 in spans:
            wrong, right = clean_a[i1:i2], clean_b[j1:j2]
            if not wrong or not right or wrong == right or len(wrong) > 12 or len(right) > 12:
                continue
            context = (clean_a[max(0, i1 - 8):i1] + clean_a[i2:i2 + 8])[-16:]
            pairs.append((wrong, right, context))
    return pairs


def evaluate(profile, rows):
    pairs = collect_pairs(rows)
    hits = [0] * 5
    latencies = []
    for wrong, right, context in pairs:
        started = perf_counter()
        suggestions = profile.suggestions(wrong, context)
        latencies.append((perf_counter() - started) * 1000)
        if right in suggestions:
            rank = suggestions.index(right)
            for k in range(rank, 5):
                hits[k] += 1
    total = len(pairs)
    return {
        "pairs": total,
        "top1": round(hits[0] / total, 4) if total else 0,
        "top3": round(hits[2] / total, 4) if total else 0,
        "top5": round(hits[4] / total, 4) if total else 0,
        "latency_p50_ms": round(statistics.median(latencies), 2) if latencies else 0,
        "latency_p95_ms": round(percentile(latencies, 95), 2),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--database", type=Path, default=settings_path().with_suffix(".utterances.sqlite3"))
    parser.add_argument("--seed", type=int, default=110)
    parser.add_argument("--train-fraction", type=float, default=0.7)
    args = parser.parse_args()
    if not 0.5 <= args.train_fraction < 1:
        parser.error("--train-fraction must be in [0.5, 1)")

    rows = utterances.list_utterances(args.database, limit=500)
    labeled = [row for row in rows if (row.get("revised_text") or row.get("teacher_text"))]
    # Keep identical base transcripts together to prevent exact-utterance leakage.
    groups = defaultdict(list)
    for row in labeled:
        base = _CLEAN.sub("", row.get("final_text") or row.get("raw_text") or "")
        groups[base].append(row)
    keys = sorted(groups)
    random.Random(args.seed).shuffle(keys)
    split = max(1, min(len(keys) - 1, round(len(keys) * args.train_fraction)))
    training = [row for key in keys[:split] for row in groups[key]]
    heldout = [row for key in keys[split:] for row in groups[key]]
    if not heldout:
        raise SystemExit("Not enough distinct labeled transcripts for a held-out evaluation.")

    with TemporaryDirectory(prefix="localdictation-candidate-baseline-") as directory:
        baseline_path = Path(directory) / "settings.toml"
        initialize_settings(baseline_path)
        baseline = Personalization(baseline_path)
        baseline_metrics = evaluate(baseline, heldout)

    with TemporaryDirectory(prefix="localdictation-candidate-train-") as directory:
        training_path = Path(directory) / "settings.toml"
        trained = prepare_training_profile(training, training_path)
        trained_metrics = evaluate(trained, heldout)
    print(f"labeled_utterances={len(labeled)} train={len(training)} heldout={len(heldout)} distinct_heldout_texts={len(keys) - split}")
    print(f"baseline_builtin_only={baseline_metrics}")
    print(f"A_personalized_train_only={trained_metrics}")


if __name__ == "__main__":
    main()
