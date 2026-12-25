#!/bin/bash
# Reusable LocalDictation gate pipeline (created once; later gates only pass
# --gate/--head). Drives: Mac fmt/test/cross-check, the parameterized Windows
# gate runner over SSH (scripts/windows/ld-gate-run.ps1 on the remote), and on
# all-green the existing packaging + Team delivery (ld-package.ps1,
# deliver-zip-to-team.sh). No per-gate script is regenerated.
#
# Usage:
#   scripts/gate_pipeline.sh --gate NAME --head SHA [--archive-sha SHA]
#       --host HOST --root DRIVE:/path/to/windows-checkout
#       [--parallel auto|yes|no] [--skip-windows]
#
# Rules covered: bat/ERRORLEVEL propagation, 14-minute per-step cap with
# process-tree cleanup (remote), per-gate logs on both sides, source/hash
# checks, Debug-only/no-model packaging, Team SHA validation + retain-five.
# Mac and remote portions run concurrently only when both sides report enough
# free RAM; otherwise serialized (Windows first, it is the long pole).
set -euo pipefail

GATE="" HEAD="" ARCHIVE_SHA="" HOST="${LD_GATE_HOST:-}"
ROOT="${LD_GATE_ROOT:-}"
PARALLEL="auto" SKIP_WINDOWS=0
REPO="$(cd "$(dirname "$0")/.." && pwd)"
while [ $# -gt 0 ]; do
  case "$1" in
    --gate) GATE="$2"; shift 2 ;;
    --head) HEAD="$2"; shift 2 ;;
    --archive-sha) ARCHIVE_SHA="$2"; shift 2 ;;
    --host) HOST="$2"; shift 2 ;;
    --root) ROOT="$2"; shift 2 ;;
    --parallel) PARALLEL="$2"; shift 2 ;;
    --skip-windows) SKIP_WINDOWS=1; shift ;;
    *) echo "unknown arg $1" >&2; exit 2 ;;
  esac
done
[ -n "$GATE" ] && [ -n "$HEAD" ] || { echo "usage: gate_pipeline.sh --gate NAME --head SHA" >&2; exit 2; }

STAMP="$(date +%Y%m%d-%H%M%S)"
[[ "$GATE" =~ ^[A-Za-z0-9][A-Za-z0-9_.-]*$ ]] || { echo "invalid gate name"; exit 2; }
ROOT="${ROOT//\\//}"
if [ "$SKIP_WINDOWS" -eq 0 ]; then
  [[ "$HOST" =~ ^[A-Za-z0-9][A-Za-z0-9_.@-]*$ && "$ROOT" =~ ^[A-Za-z]:/([A-Za-z0-9_-]+/)*[A-Za-z0-9_-]+$ ]] ||
    { echo "set --host and --root to a dedicated Windows checkout (forward slashes, no spaces)"; exit 2; }
  STAGE="${ROOT%/*}/ld-sync-staging/${STAMP}-${GATE}"
fi
LOGS="${REPO}/logs/${GATE}"
mkdir -p "$LOGS"
EVID="${LOGS}/evidence.txt"
say() { echo "[gate-pipeline $GATE] $*" | tee -a "$EVID"; }

# ---- P0 preflight: exact source identity ------------------------------------
cd "$REPO"
ACTUAL_HEAD="$(git rev-parse HEAD)"
[ "$ACTUAL_HEAD" = "$HEAD" ] || { say "P0_FAIL head=$ACTUAL_HEAD expected=$HEAD"; exit 3; }
git status --short > "${LOGS}/uncommitted.txt" || true
say "P0 head=$ACTUAL_HEAD branch=$(git branch --show-current)"
say "P0 uncommitted:"; sed 's/^/    /' "${LOGS}/uncommitted.txt" | tee -a "$EVID"

# ---- resource probe -----------------------------------------------------------
MAC_FREE_MB="$(vm_stat | awk '/^Pages free/ {gsub(/\./,"",$3); printf "%d", $3*4096/1048576}')"
WIN_FREE_MB=0
if [ "$SKIP_WINDOWS" -eq 0 ]; then
  WIN_FREE_MB="$(ssh -o ConnectTimeout=10 "$HOST" "powershell -NoProfile -Command \"(Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory/1024\"" 2>/dev/null | tr -d '\r' || echo 0)"
fi
say "resource: mac_free=${MAC_FREE_MB}MB win_free=${WIN_FREE_MB}MB"
RUN_PARALLEL=0
if [ "$PARALLEL" = "yes" ]; then RUN_PARALLEL=1
elif [ "$PARALLEL" = "no" ]; then RUN_PARALLEL=0
else
  if [ "$MAC_FREE_MB" -gt 2048 ] && [ "${WIN_FREE_MB:-0}" -gt 2048 ]; then RUN_PARALLEL=1; fi
fi
say "resource: parallel=$RUN_PARALLEL"

# ---- remote sync of the exact snapshot ---------------------------------------
sync_snapshot() {
  say "SYNC tar from HEAD=$HEAD -> $HOST:$ROOT (stage $STAGE for logs)"
  ssh -o ConnectTimeout=10 "$HOST" "powershell -NoProfile -Command \"New-Item -ItemType Directory -Force -Path '${STAGE}' | Out-Null\""
  git archive --format=tar "$HEAD" > "${LOGS}/ld-gate-src.tar"
  scp -q "${LOGS}/ld-gate-src.tar" "${HOST}:${STAGE}/ld-gate-src.tar"
  ssh -o ConnectTimeout=10 "$HOST" "powershell -NoProfile -Command \"tar -x -f ${STAGE}/ld-gate-src.tar -C '${ROOT}'\""
  if [ -n "$ARCHIVE_SHA" ]; then
    LOCAL_TAR_SHA="$(git archive --format=tar "$HEAD" | shasum -a 256 | cut -d' ' -f1)"
    say "P0 archive-sha local=$LOCAL_TAR_SHA recorded=$ARCHIVE_SHA"
  fi
}

# ---- windows gate (remote, parameterized runner) ------------------------------
run_windows() {
  say "WIN start $(date +%H:%M:%S)"
  ssh -o ConnectTimeout=10 "$HOST" "powershell -NoProfile -ExecutionPolicy Bypass -File ${ROOT}/scripts/windows/ld-gate-run.ps1 -Gate ${GATE} -Stage ${STAGE} -Root ${ROOT} -StepTimeoutMinutes 14" > "${LOGS}/win-gate.log" 2>&1
  local rc=$?
  say "WIN rc=$rc $(date +%H:%M:%S)"
  ssh -o ConnectTimeout=10 "$HOST" "type ${STAGE}\\logs-${GATE}\\status.txt" 2>/dev/null | tee -a "${LOGS}/win-status.txt" || true
  return $rc
}

# ---- mac gate ------------------------------------------------------------------
run_mac() {
  say "MAC start $(date +%H:%M:%S)"
  local model_dir="${HOME}/projects/localdictation/models/sherpa-onnx-x-asr-480ms-streaming-zipformer-transducer-zh-en-punct-int8-2026-06-05"
  export LD_CORE_DIFF_JSONL=/tmp/ld-core-diff.jsonl LD_FUZZ_JSONL=/tmp/ld-formatting-fuzz.jsonl \
    LD_LETTERS_FUZZ_JSONL=/tmp/ld-letters-fuzz.jsonl LD_PHONETIC_FUZZ_JSONL=/tmp/ld-phonetic-fuzz.jsonl \
    LD_LEXICON_OPS=/tmp/ld-lexicon-ops.jsonl LD_LEXICON_EXPECT=/tmp/ld-lexicon-diff-expected.json \
    LD_UTTERANCES_HTML=/tmp/ld-utt-html-expected.txt LD_LEXICON_EDITOR_OPS=/tmp/ld-lexicon-editor-diff.jsonl \
    LD_CROSS_BUNDLE=/tmp/ld-cross-bundle.json LD_RUST_EXPORT_OUT=/tmp/ld-rust-export.json \
    LD_MIGRATE_EXPECT=/tmp/ld-migrate-diff-expected.json LD_RUNTIME_EXPECT=/tmp/ld-runtime-diff-expected.json \
    LD_SUGGEST_EXPECT=/tmp/ld-suggest-diff-expected.json LD_EDIT_LEARNING_EXPECT=/tmp/ld-edit-learning-diff-expected.json \
    LD_BPE_MODEL="${model_dir}/bpe.model" LD_REF_BPE_VOCAB=/tmp/ref-bpe.vocab LD_MODEL_DIR="$model_dir"
  cargo fmt --all -- --check > "${LOGS}/mac-fmt.log" 2>&1 || { say "MAC fmt FAIL"; return 2; }
  cargo test --no-fail-fast --workspace > "${LOGS}/mac-test.log" 2>&1 || { say "MAC test FAIL"; return 2; }
  grep -E "test result: ok|test result: FAILED" "${LOGS}/mac-test.log" | awk '{p+=$4; f+=$6} END {print "MAC_TOTAL passed="p" failed="f}' | tee -a "$EVID"
  CC_x86_64_pc_windows_msvc=/tmp/wincc.py AR_x86_64_pc_windows_msvc=/tmp/winar.py \
    cargo check -p ld-windows -p ld-edit-harness -p ld-settings --target x86_64-pc-windows-msvc \
    > "${LOGS}/mac-cross.log" 2>&1 || { say "MAC cross FAIL"; return 2; }
  say "MAC done $(date +%H:%M:%S)"
  return 0
}

WIN_PID="" MAC_RC=0 WIN_RC=0
if [ "$SKIP_WINDOWS" -eq 0 ]; then
  sync_snapshot
  if [ "$RUN_PARALLEL" -eq 1 ]; then
    run_windows & WIN_PID=$!
    run_mac || MAC_RC=$?
    wait "$WIN_PID" || WIN_RC=$?
  else
    run_windows || WIN_RC=$?
    [ "$WIN_RC" -eq 0 ] && { run_mac || MAC_RC=$?; }
  fi
else
  run_mac || MAC_RC=$?
fi
say "RESULT mac_rc=$MAC_RC win_rc=$WIN_RC"
[ "$MAC_RC" -eq 0 ] && [ "$WIN_RC" -eq 0 ] || { say "FINAL_FAIL (no packaging)"; exit 4; }

# ---- packaging + delivery on all-green ---------------------------------------
[ "$SKIP_WINDOWS" -eq 0 ] || { say "Mac checks passed. Windows packaging skipped."; exit 0; }
say "PACK start"
ssh -o ConnectTimeout=10 "$HOST" "powershell -NoProfile -ExecutionPolicy Bypass -File ${ROOT%/*}/ld-packaging/ld-package.ps1 -Gate ${GATE} -Head ${HEAD}" > "${LOGS}/pack.log" 2>&1 || { say "PACK FAIL"; exit 5; }
ZIP_PATH="$(grep -o 'ZIP_PATH=.*' "${LOGS}/pack.log" | tail -1 | cut -d= -f2- | tr -d '\r' | sed 's|\\\\|/|g')"
ZIP_SHA="$(grep -o 'ZIP_SHA256=.*' "${LOGS}/pack.log" | tail -1 | cut -d= -f2- | tr -d '\r')"
LOCAL_ZIP="/tmp/LocalDictation-${GATE}-debug.zip"
scp -q "${HOST}:${ROOT}/packages/LocalDictation-${GATE}-debug.zip" "$LOCAL_ZIP"
LOCAL_SHA="$(shasum -a 256 "$LOCAL_ZIP" | cut -d' ' -f1)"
[ "$LOCAL_SHA" = "$(echo "$ZIP_SHA" | tr 'A-F' 'a-f')" ] || { say "SHA_MISMATCH remote=$ZIP_SHA local=$LOCAL_SHA"; exit 6; }
say "PACK sha=$LOCAL_SHA"
"${LD_DELIVERY_SH:-$HOME/projects/ld-delivery/deliver-zip-to-team.sh}" "$LOCAL_ZIP" 2>&1 | tee -a "$EVID"
# machine-generated delivery manifest next to the Team zip: HEAD, SHA,
# official commands; never hand-typed.
TEAM_DIR="${LD_TEAM_DIR:-/Volumes/Team/LocalDictation-Debug-Packages}"
MANIFEST="${TEAM_DIR}/LocalDictation-${GATE}.DELIVERY.txt"
{
  echo "gate=${GATE}"
  echo "head=${HEAD}"
  echo "zip_sha256=${LOCAL_SHA}"
  echo "generated_utc=$(date -u +%Y-%m-%dT%H:%M:%SZ)"
  echo "official_commands:"
  echo "  ld-windows.exe --test-insert-fixture --test-target-class=<class> --test-target-pid=<pid> [--test-fixture-focus-id=<automation id>]"
  echo "  ld-windows.exe --test-corr-fixture --test-target-class=<class> --test-target-pid=<pid> [--test-fixture-focus-id=<automation id>]"
  echo "  ld-windows.exe --test-corr-apply  (gate61: preset apply for the pending --test-corr-fixture bar, same isolated instance)"
  echo "  ld-windows.exe --open-settings"
  echo "acceptance: A basic insertion / B real dictation / C verifiable replacement, registered separately."
} > "${MANIFEST}"
say "MANIFEST ${MANIFEST}"
say "FINAL_GREEN $(date +%H:%M:%S) zip_sha=$LOCAL_SHA"
