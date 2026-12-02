from argparse import ArgumentParser
import json
from pathlib import Path
import sys
from time import perf_counter
import wave

from .core import Dictation, SAMPLE_RATE
from .lexicon import forget, lexicon_path, load_corrections
from .personalization import Personalization
from .settings import initialize_settings, settings_path
from .sherpa_cpu import XasrEngine
from .stability import REVISION_DELAY, StablePreview


def transcribe_wav(engine, settings, args) -> int:
    path = args.file
    stream = engine.open(settings.session_terms(args.context) if not args.snippets else ())
    preview = StablePreview(0 if args.raw_previews else REVISION_DELAY)
    with wave.open(str(path), "rb") as audio:
        if (audio.getframerate(), audio.getnchannels(), audio.getsampwidth()) != (SAMPLE_RATE, 1, 2):
            raise ValueError("WAV must be 16 kHz, mono, 16-bit PCM.")
        session = Dictation(stream)
        start = perf_counter()
        first_audio_ms = None
        while pcm := audio.readframes(640):
            update = session.feed(pcm)
            if not args.snippets:
                now = audio.tell() / SAMPLE_RATE
                text = (preview.offer(settings.format(update.text), now) if update else preview.flush(now))
                if text and first_audio_ms is None:
                    first_audio_ms = audio.tell() * 1000 // SAMPLE_RATE
                if text is not None and args.partials:
                    print(f"partial: {text}")
        finish_start = perf_counter()
        result = session.finish()
        end = perf_counter()
        seconds = audio.tell() / SAMPLE_RATE
    if args.snippets:
        text = settings.snippet(result.text) or ""
    else:
        text = settings.format(result.text, final=True)
        preview.offer(text, seconds, final=True)
    print(f"final: {text}")
    print(f"audio_s={seconds:.3f} first_preview_audio_ms={first_audio_ms} "
          f"finalize_ms={(end - finish_start) * 1000:.1f} "
          f"decode_rtf={(end - start) / max(seconds, 0.001):.3f} "
          f"rewrites={preview.rewrites} rewrites_per_min={preview.rewrites * 60 / max(seconds, 0.001):.1f} "
          f"max_backspaces={preview.max_backspaces} "
          f"hotwords={stream.hotword_count}")
    return 0 if text else 1


def main() -> int:
    parser = ArgumentParser(description="Local CPU dictation prototype")
    parser.add_argument("--model", type=Path)
    parser.add_argument("--settings", type=Path, default=settings_path())
    parser.add_argument("--threads", default=2, type=int, choices=range(1, 9), metavar="1..8")
    commands = parser.add_subparsers(dest="mode", required=True)
    wav = commands.add_parser("wav", help="Validate offline streaming with a WAV")
    wav.add_argument("file", type=Path)
    wav.add_argument("--partials", action="store_true")
    wav.add_argument("--context", default="", help="Local sample context for hotword testing")
    wav.add_argument("--raw-previews", action="store_true", help="Disable revision smoothing for comparison")
    wav.add_argument("--snippets", action="store_true", help="Only output a matching configured voice snippet")
    live = commands.add_parser("live", help="Windows microphone, live preview and final insertion")
    live.add_argument("--hotkey", help="Override the configured dictation key (MOUSE5, F8, right ctrl)")
    live.add_argument("--correct-hotkey", help="Open the correction dialog with the selected word")
    live.add_argument("--snippet-hotkey", help="Hold to say a configured voice snippet trigger")
    settings_command = commands.add_parser("config", help="Show or initialize the local settings path")
    settings_command.add_argument("--init", action="store_true", help="Create an annotated settings file if missing")
    lexicon_command = commands.add_parser("lexicon", help="Inspect or remove confirmed local corrections")
    lexicon_actions = lexicon_command.add_subparsers(dest="lexicon_action", required=True)
    lexicon_actions.add_parser("list", help="Print learned corrections as JSON")
    lexicon_forget = lexicon_actions.add_parser("forget", help="Remove a learned correction")
    lexicon_forget.add_argument("original")
    args = parser.parse_args()
    try:
        if args.mode == "config":
            if args.init:
                initialize_settings(args.settings)
            print(args.settings)
            return 0
        if args.mode == "lexicon":
            database = lexicon_path(args.settings)
            if args.lexicon_action == "list":
                print(json.dumps(load_corrections(database), ensure_ascii=False, indent=2))
            elif not forget(database, args.original.strip()):
                parser.exit(1, "No learned correction for this phrase.\n")
            return 0
        if args.model is None:
            parser.error("--model is required for wav and live")
        first_run = False
        if args.mode == "live":
            first_run = not args.settings.exists() and not args.settings.with_suffix(".json").exists()
            initialize_settings(args.settings)
        settings = Personalization(args.settings)

        def build_engine(profile):
            return XasrEngine(args.model, args.threads, profile.uses_hotwords, profile.hotword_score)

        engine = build_engine(settings)
        if args.mode == "wav":
            return transcribe_wav(engine, settings, args)
        if sys.platform != "win32":
            raise RuntimeError("Live input is currently supported only on Windows.")
        from .windows import run

        run(engine, settings, build_engine, (args.hotkey, args.correct_hotkey, args.snippet_hotkey),
            first_run=first_run and args.hotkey is None)
        return 0
    except (ValueError, OSError, RuntimeError, wave.Error) as error:
        parser.exit(1, f"Error: {error}\n")


if __name__ == "__main__":
    raise SystemExit(main())
