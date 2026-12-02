"""CPU adapter for the X-ASR streaming Transducer release."""

from pathlib import Path

from .core import SAMPLE_RATE


class XasrEngine:
    def __init__(self, model: Path, threads: int):
        import sherpa_onnx

        files = {name: model / filename for name, filename in {
            "tokens": "tokens.txt",
            "encoder": "encoder.int8.onnx",
            "decoder": "decoder.onnx",
            "joiner": "joiner.int8.onnx",
        }.items()}
        if missing := [str(path) for path in files.values() if not path.is_file()]:
            raise ValueError("Missing model files: " + ", ".join(missing))
        self._recognizer = sherpa_onnx.OnlineRecognizer.from_transducer(
            **{name: str(path) for name, path in files.items()},
            num_threads=threads,
            provider="cpu",
            model_type="zipformer2",
            sample_rate=SAMPLE_RATE,
            decoding_method="greedy_search",
            enable_endpoint_detection=True,
            debug=False,
        )

    def open(self):
        return _XasrStream(self._recognizer)


class _XasrStream:
    def __init__(self, recognizer):
        self._recognizer = recognizer
        self._stream = recognizer.create_stream()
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

        # Two model chunks give the 480 ms encoder enough right context
        # to decode speech that ends just before the input is closed.
        self._stream.accept_waveform(SAMPLE_RATE, np.zeros(SAMPLE_RATE * 960 // 1000, dtype=np.float32))
        self._stream.input_finished()
        return self._combine(self._decode())
