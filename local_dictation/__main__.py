from argparse import ArgumentParser
import json
import os
from pathlib import Path
import sys
from time import perf_counter
import wave

from .core import Dictation, SAMPLE_RATE
from .lexicon import (
    demote_stale_rules,
    export_bundle,
    forget,
    import_bundle,
    lexicon_path,
    list_events,
    load_corrections,
    personal_stats,
    prune_stale_auto_hotwords,
    rebuild_from_events,
)
from .personalization import Personalization
from .provider import UpstreamOpenAiAsrProvider, XasrProvider
from .server import DEFAULT_SERVER_HOST, DEFAULT_SERVER_PORT, GatewayRuntime, create_server
from .settings import initialize_settings, settings_path
from .sherpa_cpu import XasrEngine
from .smart_correct import LlmConfig, resolve_local_disambiguator
from .stability import REVISION_DELAY, StablePreview
from .utterances import (
    classify_error,
    label_utterance,
    list_utterances,
    utterance_audio_root,
    utterance_db_path,
    utterance_stats,
)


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
    parser = ArgumentParser(description="LocalDictation personal speech service and desktop client")
    parser.add_argument("--model", type=Path)
    parser.add_argument("--settings", type=Path, default=settings_path())
    parser.add_argument("--threads", default=2, type=int, choices=range(1, 9), metavar="1..8")
    parser.add_argument(
        "--local-llm-model",
        default=os.environ.get("LOCAL_DICTATION_LOCAL_MODEL", "auto"),
        help="Offline local Ollama model for contextual disambiguation ('auto', model tag, or 'off')",
    )
    parser.add_argument(
        "--local-llm-url",
        default=os.environ.get("LOCAL_DICTATION_LOCAL_URL", "http://127.0.0.1:11434"),
        help="Local Ollama base URL for contextual disambiguation",
    )
    commands = parser.add_subparsers(dest="mode", required=True)
    wav = commands.add_parser("wav", help="Validate offline streaming with a WAV")
    wav.add_argument("file", type=Path)
    wav.add_argument("--partials", action="store_true")
    wav.add_argument("--context", default="", help="Local sample context for hotword testing")
    wav.add_argument("--raw-previews", action="store_true", help="Disable revision smoothing for comparison")
    wav.add_argument("--snippets", action="store_true", help="Only output a matching configured voice snippet")
    live = commands.add_parser("live", help="Windows microphone, live preview and final insertion")
    live.add_argument("--hotkey", help="Override the configured dictation key (MOUSE4/5, F1-F12, right ctrl)")
    live.add_argument("--correct-hotkey", help="Open the correction dialog with the selected word")
    live.add_argument("--snippet-hotkey", help="Hold to say a configured voice snippet trigger")
    serve = commands.add_parser("serve", help="Run OpenAI-compatible personal speech & lexicon HTTP server")
    serve.add_argument("--host", default=DEFAULT_SERVER_HOST)
    serve.add_argument("--port", type=int, default=DEFAULT_SERVER_PORT)
    serve.add_argument("--api-key", default=os.environ.get("LOCAL_DICTATION_API_KEY", ""))
    serve.add_argument("--upstream-url", default=os.environ.get("LOCAL_DICTATION_UPSTREAM_URL", ""))
    serve.add_argument("--upstream-key", default=os.environ.get("LOCAL_DICTATION_UPSTREAM_KEY", ""))
    serve.add_argument("--upstream-model", default=os.environ.get("LOCAL_DICTATION_UPSTREAM_MODEL", "whisper-1"))
    serve.add_argument(
        "--llm-provider",
        default=os.environ.get("LOCAL_DICTATION_LLM_PROVIDER", "auto"),
        choices=("auto", "gemini", "opencode-go", "opencode-zen", "openai"),
        help="Optional smart-correction LLM provider (gemini, opencode-go, opencode-zen, openai)",
    )
    serve.add_argument("--llm-url", default=os.environ.get("LOCAL_DICTATION_LLM_URL", ""))
    serve.add_argument(
        "--llm-key",
        default=(
            os.environ.get("LOCAL_DICTATION_LLM_KEY")
            or os.environ.get("GEMINI_API_KEY")
            or os.environ.get("OPENCODE_API_KEY")
            or ""
        ),
    )
    serve.add_argument("--llm-model", default=os.environ.get("LOCAL_DICTATION_LLM_MODEL", ""))
    serve.add_argument("--no-google-search", action="store_true", help="Disable Gemini google_search grounding tool")
    serve.add_argument("--utterance-dir", type=Path, default=None, help="Directory for saved utterance WAV clips")
    serve.add_argument("--max-audio-mb", type=int, default=500, help="Max disk budget (MB) for archived WAV clips")
    archive = serve.add_mutually_exclusive_group()
    archive.add_argument("--save-audio", dest="save_audio", action="store_true", help="Opt in to saving utterance WAV recordings")
    archive.add_argument("--no-save-audio", dest="save_audio", action="store_false", help="Keep WAV archiving disabled (default)")
    serve.add_argument("--online-correction", action="store_true", help="Allow text queries to external correction services")
    serve.set_defaults(save_audio=False)
    settings_command = commands.add_parser("config", help="Show or initialize the local settings path")
    settings_command.add_argument("--init", action="store_true", help="Create an annotated settings file if missing")
    lexicon_command = commands.add_parser("lexicon", help="Inspect, export, rebuild or remove local corrections")
    lexicon_actions = lexicon_command.add_subparsers(dest="lexicon_action", required=True)
    lexicon_actions.add_parser("list", help="Print learned corrections as JSON")
    lexicon_actions.add_parser("export", help="Export portable personal language bundle JSON")
    lexicon_import = lexicon_actions.add_parser("import", help="Import portable personal language bundle JSON")
    lexicon_import.add_argument("file", type=Path)
    lexicon_import.add_argument("--replace", action="store_true")
    lexicon_actions.add_parser("rebuild", help="Rebuild active corrections from immutable events")
    lexicon_events = lexicon_actions.add_parser("events", help="Print recent immutable correction events")
    lexicon_events.add_argument("--limit", type=int, default=50)
    lexicon_actions.add_parser("stats", help="Print local personal language statistics as JSON")
    lexicon_actions.add_parser("prune", help="Prune stale 1-shot hotwords (>30d) and demote dormant rules (>180d)")
    lexicon_forget = lexicon_actions.add_parser("forget", help="Remove a learned correction")
    lexicon_forget.add_argument("original")
    corpus_command = commands.add_parser("corpus", help="Inspect archived speech WAVs, error taxonomy, and replay benchmarks")
    corpus_actions = corpus_command.add_subparsers(dest="corpus_action", required=True)
    corpus_list = corpus_actions.add_parser("list", help="List archived utterances")
    corpus_list.add_argument("--status", default="")
    corpus_list.add_argument("--category", default="")
    corpus_list.add_argument("--limit", type=int, default=50)
    corpus_actions.add_parser("stats", help="Print utterance counts and error taxonomy breakdown")
    corpus_label = corpus_actions.add_parser("label", help="Attach teacher/Doubao transcript and classify error")
    corpus_label.add_argument("utterance_id")
    corpus_label.add_argument("--teacher", required=True)
    corpus_label.add_argument("--source", default="doubao-mac")
    corpus_replay = corpus_actions.add_parser("replay", help="Replay labeled WAV clips through local X-ASR model")
    corpus_replay.add_argument("--limit", type=int, default=50)
    corpus_replay.add_argument("--errors-only", action="store_true")
    corpus_replay.add_argument("--utterance-dir", type=Path, default=None)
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
            elif args.lexicon_action == "export":
                print(json.dumps(export_bundle(database), ensure_ascii=False, indent=2))
            elif args.lexicon_action == "import":
                bundle = json.loads(args.file.read_text(encoding="utf-8"))
                import_bundle(database, bundle, replace=args.replace)
            elif args.lexicon_action == "rebuild":
                print(json.dumps(rebuild_from_events(database), ensure_ascii=False, indent=2))
            elif args.lexicon_action == "events":
                print(json.dumps(list_events(database, limit=args.limit), ensure_ascii=False, indent=2))
            elif args.lexicon_action == "stats":
                print(json.dumps(personal_stats(database), ensure_ascii=False, indent=2))
            elif args.lexicon_action == "prune":
                pruned = prune_stale_auto_hotwords(database, ttl_days=30)
                demoted = demote_stale_rules(database, ttl_days=180)
                print(json.dumps({"pruned_hotwords": pruned, "demoted_rules": demoted}, ensure_ascii=False, indent=2))
            elif not forget(database, args.original.strip()):
                parser.exit(1, "No learned correction for this phrase.\n")
            return 0

        if args.mode == "corpus":
            u_db = utterance_db_path(args.settings)
            if args.corpus_action == "stats":
                print(json.dumps(utterance_stats(u_db), ensure_ascii=False, indent=2))
                return 0
            if args.corpus_action == "list":
                rows = list_utterances(
                    u_db,
                    status=args.status,
                    error_category=args.category,
                    limit=args.limit,
                )
                print(json.dumps(rows, ensure_ascii=False, indent=2))
                return 0
            if args.corpus_action == "label":
                updated = label_utterance(
                    u_db,
                    args.utterance_id,
                    teacher_text=args.teacher,
                    teacher_source=args.source,
                )
                print(json.dumps(updated, ensure_ascii=False, indent=2))
                return 0
            if args.corpus_action == "replay":
                if args.model is None:
                    parser.error("corpus replay requires --model")
                from .provider import decode_wav_bytes

                initialize_settings(args.settings)
                settings = Personalization(args.settings)
                engine = XasrEngine(args.model, args.threads, settings.uses_hotwords, settings.hotword_score)
                audio_root = utterance_audio_root(args.settings, args.utterance_dir)
                rows = list_utterances(
                    u_db,
                    status="errors" if args.errors_only else "",
                    limit=args.limit,
                )
                report_items = []
                improved = 0
                evaluated = 0
                for row in rows:
                    ref = row["revised_text"] or row["teacher_text"]
                    if not ref or not row["audio_relpath"]:
                        continue
                    wav_file = audio_root / row["audio_relpath"]
                    if not wav_file.is_file():
                        continue
                    pcm, _ = decode_wav_bytes(wav_file.read_bytes())
                    stream = engine.open(settings.session_terms())
                    session = Dictation(stream)
                    session.feed(pcm)
                    new_raw = session.finish().text
                    new_final = settings.format(new_raw, final=True)
                    old_cer = classify_error(row["final_text"] or row["raw_text"], ref)["cer"]
                    new_analysis = classify_error(new_final, ref)
                    evaluated += 1
                    if new_analysis["cer"] < old_cer:
                        improved += 1
                    report_items.append({
                        "id": row["id"],
                        "reference": ref,
                        "old_text": row["final_text"] or row["raw_text"],
                        "new_text": new_final,
                        "old_cer": old_cer,
                        "new_cer": new_analysis["cer"],
                        "category": new_analysis["error_category"],
                    })
                print(
                    json.dumps(
                        {"evaluated": evaluated, "improved": improved, "items": report_items},
                        ensure_ascii=False,
                        indent=2,
                    )
                )
                return 0

        if args.mode == "serve":
            initialize_settings(args.settings)
            settings = Personalization(args.settings)
            if args.upstream_url:
                provider = UpstreamOpenAiAsrProvider(
                    args.upstream_url,
                    api_key=args.upstream_key,
                    model_id=args.upstream_model,
                )
            elif args.model is not None:
                provider = XasrProvider(
                    args.model,
                    threads=args.threads,
                    enable_hotwords=settings.uses_hotwords,
                    hotword_score=settings.hotword_score,
                )
            else:
                parser.error("serve requires either --model or --upstream-url")
            llm_config = LlmConfig(
                base_url=args.llm_url,
                api_key=args.llm_key,
                model=args.llm_model,
                provider=args.llm_provider,
                enable_google_search=not args.no_google_search,
            )
            disambiguator = resolve_local_disambiguator(args.local_llm_model, args.local_llm_url)
            runtime = GatewayRuntime(
                provider=provider,
                settings_path=args.settings,
                api_key=args.api_key,
                llm_config=llm_config,
                save_audio=args.save_audio,
                utterance_dir=args.utterance_dir,
                max_audio_mb=args.max_audio_mb,
                online_correction=args.online_correction,
                disambiguator=disambiguator,
            )
            server = create_server(args.host, args.port, runtime)
            llm_info = "local phonetic"
            if args.online_correction:
                llm_info = (f"{llm_config.resolved_provider}:{llm_config.resolved_model}"
                            if llm_config.enabled else "wiki+phonetic")
            ctx_info = disambiguator.model if disambiguator and disambiguator.enabled else "off"
            print(f"LocalDictation server listening on http://{args.host}:{args.port} "
                  f"(provider={provider.name}, model={provider.model_id}, "
                  f"contextual_llm={ctx_info}, smart_correct={llm_info})", flush=True)
            try:
                server.serve_forever()
            except KeyboardInterrupt:
                pass
            finally:
                server.server_close()
            return 0

        if args.model is None:
            parser.error("--model is required for wav and live")
        first_run = False
        if args.mode == "live":
            first_run = not args.settings.exists() and not args.settings.with_suffix(".json").exists()
            initialize_settings(args.settings)
        settings = Personalization(args.settings)

        # TOML correction rules predate the SQLite dictionary. Move them once at startup so
        # the Windows GUI and recognizer share a single authoritative correction store.
        if (args.mode == "live" and sys.platform == "win32"
                and (settings.manual_corrections or settings.hotwords)):
            from .lexicon_editor import LexiconEditor

            LexiconEditor(args.settings).request({"action": "migrate_config"})
            settings = Personalization(args.settings)

        def build_engine(profile):
            return XasrEngine(args.model, args.threads, profile.uses_hotwords, profile.hotword_score)

        engine = build_engine(settings)
        if args.mode == "wav":
            return transcribe_wav(engine, settings, args)
        if sys.platform != "win32":
            raise RuntimeError("Live input is currently supported only on Windows.")
        from .windows import run

        disambiguator = resolve_local_disambiguator(args.local_llm_model, args.local_llm_url)
        run(engine, settings, build_engine, (args.hotkey, args.correct_hotkey, args.snippet_hotkey),
            first_run=first_run and args.hotkey is None, disambiguator=disambiguator)
        return 0
    except (ValueError, OSError, RuntimeError, wave.Error, json.JSONDecodeError) as error:
        parser.exit(1, f"Error: {error}\n")


if __name__ == "__main__":
    raise SystemExit(main())
