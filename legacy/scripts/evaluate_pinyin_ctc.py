#!/usr/bin/env python3
"""Offline A/B pronunciation-evidence check for the optional SenseVoice Pinyin CTC model.

This is an evaluation harness, not a runtime dependency. It prints aggregates only. The
model card's ONNX expects SenseVoice frontend features, so FunASR supplies the frontend.
"""

import argparse
import json
from pathlib import Path
import random
import re
import statistics
import sys
from time import perf_counter

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from local_dictation import utterances  # noqa: E402
from local_dictation.settings import settings_path  # noqa: E402


_CLEAN = re.compile(r"[\s\.,!?;:\"'`~\-—_()（）【】\[\]{}<>《》、。，！？；：“”‘’]+")
_TOKEN = re.compile(r"[\u3400-\u9fff]+|[A-Za-z][A-Za-z0-9+#.-]*|[0-9]+")


def edit_distance(a, b):
    prev = list(range(len(b) + 1))
    for i, ca in enumerate(a, 1):
        curr = [i]
        for j, cb in enumerate(b, 1):
            curr.append(min(prev[j] + 1, curr[-1] + 1, prev[j - 1] + (ca != cb)))
        prev = curr
    return prev[-1]


def token_error_rate(predicted, expected):
    # Tone is omitted in this first retrieval screen: personal mispronunciation and
    # teacher-side semantic spelling need a separate tone-calibrated analysis.
    strip_tone = lambda tokens: [re.sub(r"[1-5]$", "", token) for token in tokens]
    return edit_distance(strip_tone(predicted), strip_tone(expected)) / max(1, len(expected))


def percentile(values, pct):
    values = sorted(values)
    if not values:
        return 0.0
    return values[min(len(values) - 1, round((len(values) - 1) * pct / 100))]


def transcript_pinyin(text, lazy_pinyin, style, glossary):
    clean = _CLEAN.sub("", text)
    tokens = []
    for chunk in _TOKEN.findall(clean):
        if "\u3400" <= chunk[0] <= "\u9fff":
            tokens.extend(lazy_pinyin(chunk, style=style, neutral_tone_with_five=True))
        elif chunk[0].isalpha():
            readings = glossary.get(chunk.casefold())
            if not readings:
                return None
            tokens.extend(readings[0])
        else:
            return None
    return [token for token in tokens if token]


def load_data(database, audio_root, seed, train_fraction, lazy_pinyin, style, glossary):
    rows = utterances.list_utterances(database, limit=500)
    labeled = [row for row in rows if row.get("revised_text") or row.get("teacher_text")]
    grouped = {}
    for row in labeled:
        base = _CLEAN.sub("", row.get("final_text") or row.get("raw_text") or "")
        grouped.setdefault(base, []).append(row)
    keys = sorted(grouped)
    random.Random(seed).shuffle(keys)
    split = max(1, min(len(keys) - 1, round(len(keys) * train_fraction)))
    heldout = [row for key in keys[split:] for row in grouped[key]]
    pairs = []
    for row in heldout:
        baseline = row.get("final_text") or row.get("raw_text") or ""
        target = row.get("revised_text") or row.get("teacher_text") or ""
        if baseline == target:
            continue
        rel = row.get("audio_relpath") or ""
        wav = (audio_root / rel).resolve() if rel else None
        if not wav or not wav.is_file():
            continue
        baseline_py = transcript_pinyin(baseline, lazy_pinyin, style, glossary)
        target_py = transcript_pinyin(target, lazy_pinyin, style, glossary)
        if baseline_py and target_py:
            pairs.append((row, baseline, target, wav, baseline_py, target_py))
    return len(labeled), len(heldout), pairs


def decode_ctc(log_probs, id2token, blank_id=0):
    ids = []
    previous = blank_id
    for index in range(log_probs.shape[0]):
        token_id = int(log_probs[index, 0].argmax())
        if token_id != blank_id and token_id != previous:
            ids.append(token_id)
        previous = token_id
    return [id2token.get(token_id, "<unk>") for token_id in ids]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--database", type=Path, default=settings_path().with_suffix(".utterances.sqlite3"))
    parser.add_argument("--audio-root", type=Path, default=settings_path().parent / "utterances")
    parser.add_argument("--model", type=Path, default=Path.home() / ".cache/LocalDictation/pinyin-dual/sensevoice_dual_int8.onnx")
    parser.add_argument("--vocab", type=Path, default=Path.home() / ".cache/LocalDictation/pinyin-dual/vocab_pinyin.json")
    parser.add_argument("--frontend-model", default="iic/SenseVoiceSmall")
    parser.add_argument("--seed", type=int, default=110)
    parser.add_argument("--train-fraction", type=float, default=0.7)
    parser.add_argument("--limit", type=int, default=0, help="Optional small smoke-test limit")
    args = parser.parse_args()

    import numpy as np
    import onnxruntime as ort
    import torch
    import torchaudio
    from funasr import AutoModel
    from pypinyin import Style, lazy_pinyin
    from local_dictation.phonetic import BUILTIN_GLOSSARY

    glossary = {term.casefold(): tuple(reading.split() for reading in readings)
                for term, readings in BUILTIN_GLOSSARY.items()}
    labeled_count, heldout_count, usable = load_data(
        args.database, args.audio_root, args.seed, args.train_fraction,
        lazy_pinyin, Style.TONE3, glossary,
    )
    if args.limit:
        usable = usable[:args.limit]
    if not usable:
        raise SystemExit("No held-out Chinese / known-term corrections have archived WAV files.")

    with args.vocab.open(encoding="utf-8") as stream:
        token2id = json.load(stream)
    id2token = {int(index): token for token, index in token2id.items()}
    frontend = AutoModel(model=args.frontend_model, disable_update=True, device="cpu").kwargs["frontend"]
    options = ort.SessionOptions()
    options.inter_op_num_threads = 1
    options.intra_op_num_threads = 2
    session = ort.InferenceSession(str(args.model), sess_options=options, providers=["CPUExecutionProvider"])

    baseline_errors, pinyin_errors, latencies, wins = [], [], [], 0
    failed = 0
    for row, baseline, target, wav_path, baseline_py, target_py in usable:
        try:
            started = perf_counter()
            waveform, sample_rate = torchaudio.load(str(wav_path))
            if sample_rate != 16000:
                waveform = torchaudio.functional.resample(waveform, sample_rate, 16000)
            if waveform.shape[0] > 1:
                waveform = waveform.mean(0, keepdim=True)
            waveform = waveform / (waveform.abs().max() + 1e-8)
            lengths = torch.tensor([waveform.shape[1]])
            with torch.no_grad():
                features, feature_lengths = frontend(waveform, lengths)
            outputs = session.run(None, {
                "feats": features.numpy().astype(np.float32),
                "feats_lens": feature_lengths.numpy().astype(np.int32),
            })
            predicted = decode_ctc(outputs[1], id2token)
            latencies.append((perf_counter() - started) * 1000)
            base_error = token_error_rate(baseline_py, target_py)
            pinyin_error = token_error_rate(predicted, target_py)
            baseline_errors.append(base_error)
            pinyin_errors.append(pinyin_error)
            wins += pinyin_error < base_error
        except Exception:
            failed += 1

    count = len(latencies)
    print(f"labeled={labeled_count} heldout={heldout_count} known_pronunciation_with_audio={len(usable)} evaluated={count} failed={failed}")
    if count:
        print({
            "X_ASR_text_to_corrected_pinyin_TER": round(statistics.mean(baseline_errors), 4),
            "B_audio_pinyin_to_corrected_text_pinyin_TER": round(statistics.mean(pinyin_errors), 4),
            "B_closer_than_X_ASR_count": wins,
            "extra_latency_p50_ms": round(statistics.median(latencies), 1),
            "extra_latency_p95_ms": round(percentile(latencies, 95), 1),
        })


if __name__ == "__main__":
    main()
