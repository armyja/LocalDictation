from argparse import ArgumentParser
from pathlib import Path
import sys
from time import perf_counter
import wave

from .core import Dictation, SAMPLE_RATE
from .sherpa_cpu import XasrEngine


def transcribe_wav(engine: XasrEngine, path: Path, show_partials: bool) -> int:
    with wave.open(str(path), "rb") as audio:
        if (audio.getframerate(), audio.getnchannels(), audio.getsampwidth()) != (SAMPLE_RATE, 1, 2):
            raise ValueError("WAV must be 16 kHz, mono, 16-bit PCM.")
        session = Dictation(engine.open())
        start = perf_counter()
        first_audio_ms = None
        while pcm := audio.readframes(640):
            update = session.feed(pcm)
            if update and update.text:
                if first_audio_ms is None:
                    first_audio_ms = audio.tell() * 1000 // SAMPLE_RATE
                if show_partials:
                    print(f"partial: {update.text}")
        finish_start = perf_counter()
        result = session.finish()
        end = perf_counter()
        seconds = audio.tell() / SAMPLE_RATE
    print(f"final: {result.text}")
    print(f"audio_s={seconds:.3f} first_preview_audio_ms={first_audio_ms} "
          f"finalize_ms={(end - finish_start) * 1000:.1f} "
          f"decode_rtf={(end - start) / max(seconds, 0.001):.3f}")
    return 0 if result.text else 1


def main() -> int:
    parser = ArgumentParser(description="Local CPU dictation prototype")
    parser.add_argument("--model", required=True, type=Path)
    parser.add_argument("--threads", default=2, type=int, choices=range(1, 9), metavar="1..8")
    commands = parser.add_subparsers(dest="mode", required=True)
    wav = commands.add_parser("wav", help="Validate offline streaming with a WAV")
    wav.add_argument("file", type=Path)
    wav.add_argument("--partials", action="store_true")
    live = commands.add_parser("live", help="Windows microphone, live preview and final insertion")
    live.add_argument("--hotkey", default="f8", help="Hold one key or mouse button (F8, right ctrl, MOUSE5)")
    live.add_argument("--preview", choices=("inline", "overlay", "window"), default="inline",
                      help="Preview in the target control or on its window (window is an alias for overlay)")
    args = parser.parse_args()
    try:
        engine = XasrEngine(args.model, args.threads)
        if args.mode == "wav":
            return transcribe_wav(engine, args.file, args.partials)
        if sys.platform != "win32":
            raise RuntimeError("Live input is currently supported only on Windows.")
        from .windows import run

        run(engine, args.hotkey, inline_preview=args.preview == "inline")
        return 0
    except (ValueError, OSError, RuntimeError, wave.Error) as error:
        parser.exit(1, f"Error: {error}\n")


if __name__ == "__main__":
    raise SystemExit(main())
