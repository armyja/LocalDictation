"""CPU adapter for the X-ASR streaming Transducer release."""

from pathlib import Path
import re
from tempfile import TemporaryDirectory

from .core import SAMPLE_RATE

# Trailing silence fed at key-up. The streaming model needs right context
# before it emits the last syllable: on 108 two-character clips, 0.96 s
# dropped the final character 11 times, 1.04 s 4 times, and 1.2 s never.
# Padding is decoded immediately, so it costs no real time.
FINAL_SILENCE_MS = 1200


class XasrEngine:
    def __init__(self, model: Path, threads: int, enable_hotwords=False, hotword_score=1.5):
        import sherpa_onnx

        files = {name: model / filename for name, filename in {
            "tokens": "tokens.txt",
            "encoder": "encoder.int8.onnx",
            "decoder": "decoder.onnx",
            "joiner": "joiner.int8.onnx",
        }.items()}
        if missing := [str(path) for path in files.values() if not path.is_file()]:
            raise ValueError("Missing model files: " + ", ".join(missing))
        common = dict(
            **{name: str(path) for name, path in files.items()},
            num_threads=threads,
            provider="cpu",
            model_type="zipformer2",
            sample_rate=SAMPLE_RATE,
            enable_endpoint_detection=True,
            debug=False,
        )
        self._tokenizer = None
        self._tokens = set()
        if enable_hotwords:
            import sentencepiece

            bpe = model / "bpe.model"
            if not bpe.is_file():
                raise ValueError(f"Missing tokenizer required for hotwords: {bpe}")
            self._tokenizer = sentencepiece.SentencePieceProcessor(model_file=str(bpe))
            self._tokens = {line.rsplit(maxsplit=1)[0] for line in files["tokens"].read_text(encoding="utf-8").splitlines()
                            if line.strip()}
            with TemporaryDirectory() as directory:
                vocab = Path(directory) / "bpe.vocab"
                vocab.write_text("".join(f"{self._tokenizer.id_to_piece(i)}\t{self._tokenizer.get_score(i)}\n"
                                         for i in range(len(self._tokenizer))), encoding="utf-8")
                self._recognizer = sherpa_onnx.OnlineRecognizer.from_transducer(
                    **common, decoding_method="modified_beam_search", max_active_paths=4,
                    modeling_unit="bpe", bpe_vocab=str(vocab), hotwords_score=hotword_score,
                )
        else:
            self._recognizer = sherpa_onnx.OnlineRecognizer.from_transducer(**common, decoding_method="greedy_search")

    def open(self, hotwords=()):
        terms = []
        if self._tokenizer is not None:
            for term in hotwords:
                # X-ASR's CJK vocabulary uses pieces such as ▁马 and ▁龙.
                # Split Han characters before the library applies BPE to each word.
                words = re.findall(r"[A-Za-z0-9]+(?:[.'-][A-Za-z0-9]+)*|[^\s]", term)
                pieces = [piece for word in words for piece in self._tokenizer.encode(word, out_type=str)]
                if pieces and all(piece != "<unk>" and piece in self._tokens for piece in pieces):
                    terms.append(" ".join(words))
        return _XasrStream(self._recognizer, terms)


class _XasrStream:
    def __init__(self, recognizer, hotwords):
        self._recognizer = recognizer
        self.hotword_count = len(hotwords)
        self._stream = recognizer.create_stream("/".join(hotwords) or None)
        self._segments: list[str] = []

    def _decode(self) -> str:
        while self._recognizer.is_ready(self._stream):
            self._recognizer.decode_stream(self._stream)
        return self._recognizer.get_result(self._stream).strip()

    def _combine(self, text: str) -> str:
        out = ""
        for part in (*self._segments, text):
            if not part:
                continue
            if out and out[-1].isascii() and out[-1].isalnum() and part[0].isascii() and part[0].isalnum():
                out += " "
            out += part
        return out

    def feed(self, pcm: bytes) -> str:
        import numpy as np

        samples = np.frombuffer(pcm, dtype="<i2").astype(np.float32) / 32768
        self._stream.accept_waveform(SAMPLE_RATE, samples)
        text = self._decode()
        if self._recognizer.is_endpoint(self._stream) and text:
            self._segments.append(text)
            self._recognizer.reset(self._stream)
            text = ""
        return self._combine(text)

    def finish(self) -> str:
        import numpy as np

        self._stream.accept_waveform(SAMPLE_RATE, np.zeros(SAMPLE_RATE * FINAL_SILENCE_MS // 1000, dtype=np.float32))
        self._stream.input_finished()
        return self._combine(self._decode())
