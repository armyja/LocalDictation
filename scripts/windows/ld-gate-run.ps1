param(
  [Parameter(Mandatory = $true)][ValidatePattern('^[A-Za-z0-9][A-Za-z0-9_.-]*$')][string]$Gate,
  [Parameter(Mandatory = $true)][string]$Stage,
  [string]$Root = (Join-Path $PSScriptRoot '..\..'),
  [ValidateRange(1, 14)][int]$StepTimeoutMinutes = 14
)
# Parameterized Windows Debug gate runner (improves the per-gate staging chain
# D3 kept in ld-sync-staging into one reusable script; same step order, same
# bat ERRORLEVEL discipline, same 14-minute watchdog + process-tree cleanup).
# The Mac-side orchestrator (scripts/gate_pipeline.sh) drives this over SSH;
# packaging/delivery stay in ld-package.ps1 and deliver-zip-to-team.sh.
$ErrorActionPreference = 'Stop'
$Root = (Resolve-Path -LiteralPath $Root).Path
if ($env:CARGO_TARGET_DIR) { throw 'Use the workspace output directory for this gate.' }
$Stage = [IO.Path]::GetFullPath($Stage)
$env:TEMP = $env:TMP = $env:TMPDIR = Join-Path $Stage 'tmp'
New-Item -ItemType Directory -Force -Path $env:TEMP | Out-Null
$Logs = Join-Path $Stage "logs-$Gate"
# Preserve the external packager's per-run input without redirecting Cargo.
$T = Join-Path $Root "target\$Gate"
$built = Join-Path $Root 'target\x86_64-pc-windows-msvc\debug'
if (Test-Path -LiteralPath $T) { throw 'Use a fresh gate name' }
$STEM = 'sherpa-onnx-v1.13.8-win-x64-shared-MT-Release-lib'
$dlls = @('onnxruntime.dll', 'onnxruntime_providers_shared.dll', 'sherpa-onnx-c-api.dll', 'sherpa-onnx-cxx-api.dll')
New-Item -ItemType Directory -Force -Path $Logs | Out-Null
function Set-Status([string]$s) { Set-Content -Path (Join-Path $Logs 'status.txt') -Value $s -Encoding ASCII }
function Stop-Tree([int]$ProcId) {
  if ($ProcId -gt 0) { & taskkill /T /F /PID $ProcId 2>&1 | Out-Null }
}
function Invoke-Capped([string]$Name, [string]$Command, [switch]$NoThrow) {
  # D3's proven bat pattern: the exit code is written by cmd itself into a
  # file (Start-Process .ExitCode was unreliable over SSH), and the 14-minute
  # watchdog kills the whole process tree on expiry.
  Set-Status "$Name RUNNING"
  $outLog = Join-Path $Logs "$Name.out.log"
  $exitLog = Join-Path $Logs "$Name.exit"
  # gate35: `&` separates the two commands but %ERRORLEVEL% expands at cmd
  # parse time, so every step recorded the startup value (0) even when cargo
  # failed (gate35 false green: 06-build-exes failed, exes missing). `/v:on`
  # plus delayed expansion reads the ERRORLEVEL after the command ran.
  $cmdLine = "$Command > `"$outLog`" 2>&1 & echo EXITCODE=!ERRORLEVEL! > `"$exitLog`""
  $job = Start-Process -FilePath cmd.exe -ArgumentList '/v:on', '/c', $cmdLine -PassThru -WindowStyle Hidden
  if (-not $job.WaitForExit($StepTimeoutMinutes * 60 * 1000)) {
    Stop-Tree $job.Id
    Set-Content -Path $exitLog -Value "EXITCODE=-1 TIMEOUT" -Encoding ASCII
    Set-Status "${Name}_TIMEOUT"
    throw "$Name TIMEOUT after $StepTimeoutMinutes minutes"
  }
  $raw = Get-Content -LiteralPath $exitLog -Raw -ErrorAction Stop
  if ($raw -notmatch 'EXITCODE=(\d+)') { $code = 'UNKNOWN'; Set-Status "${Name}_FAIL" } else { $code = $Matches[1] }
  if ($code -ne '0' -and -not $NoThrow) { throw "$Name FAIL exit=$code" }
  Set-Status "$Name DONE exit=$code"
  return $code
}
try {
  Set-Status 'STEP0 prebuilt-cache RUNNING'
  $srcLib = Join-Path $Root "target\canonical-gate\sherpa-onnx-prebuilt\$STEM\lib"
  if (!$env:SHERPA_ONNX_LIB_DIR -and (Test-Path -LiteralPath $srcLib)) {
    $env:SHERPA_ONNX_LIB_DIR = $srcLib
  }
  if ($env:SHERPA_ONNX_LIB_DIR) { $env:PATH = "$env:SHERPA_ONNX_LIB_DIR;$env:PATH" }
  Set-Status 'STEP0 prebuilt-cache DONE'

  Set-Status 'STEP1 vcvars RUNNING'
  if (!$env:INCLUDE -or !$env:LIB) {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    $vs = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if (!$vs) { throw 'MSVC x64 tools missing' }
    $vcvars = Join-Path $vs 'VC\Auxiliary\Build\vcvars64.bat'
    cmd.exe /d /c "call `"$vcvars`" >nul 2>&1 && set" | ForEach-Object {
      if ($_ -match '^([^=]+)=(.*)$') { Set-Item -Path ("Env:" + $matches[1]) -Value $matches[2] }
    }
    if (!$env:INCLUDE -or !$env:LIB) { throw 'MSVC environment unavailable' }
  }
  $env:TEMP = $env:TMP = $env:TMPDIR = Join-Path $Stage 'tmp'
  Set-Status 'STEP1 vcvars DONE'

  Set-Location $Root
  Invoke-Capped '02-fmt' 'cargo fmt --all -- --check'
  Invoke-Capped '03-check' 'cargo check --locked --target x86_64-pc-windows-msvc --workspace'
  Invoke-Capped '04-check-tests' 'cargo check --locked --target x86_64-pc-windows-msvc --workspace --tests'
  # gate35: 05 must not throw before the OOM retry can run - the retry was
  # unreachable because Invoke-Capped threw on the first OOM failure.
  $code5 = Invoke-Capped '05-test-no-run' 'cargo test --locked --target x86_64-pc-windows-msvc --workspace --no-run' -NoThrow

  Set-Status 'STEP5b OOM retry RUNNING'
  $oomLog = Join-Path $Logs '05-test-no-run.out.log'
  $oom = if (Test-Path $oomLog) {
    Select-String -Path $oomLog -Pattern '0xc0000409|LNK1102|1455|rust_oom' -Quiet
  } else { $false }
  if ($oom) {
    Invoke-Capped '05b-test-no-run' 'cargo test --locked --target x86_64-pc-windows-msvc --workspace --no-run'
  } elseif ($code5 -ne '0') {
    throw "05-test-no-run FAIL exit=$code5"
  } else { Set-Status 'STEP5b no-OOM skip' }

  Invoke-Capped '06-build-exes' 'cargo build --locked --target x86_64-pc-windows-msvc -p ld-windows -p ld-settings -p ld-edit-harness'
  Set-Status 'STEP6b dll copy RUNNING'
  $dbg = Join-Path $T 'debug'
  New-Item -ItemType Directory -Force -Path $dbg | Out-Null
  $runtime = if ($env:SHERPA_ONNX_LIB_DIR) { $env:SHERPA_ONNX_LIB_DIR } else { $built }
  foreach ($d in $dlls) { Copy-Item -LiteralPath (Join-Path $runtime $d) -Destination $dbg }
  foreach ($exe in 'ld-windows.exe','ld-settings.exe','ld-edit-harness.exe') {
    Copy-Item -LiteralPath (Join-Path $built $exe) -Destination $dbg
  }
  $fixtures = New-Item -ItemType Directory -Path (Join-Path $dbg 'fixtures')
  Copy-Item -LiteralPath (Join-Path $Root 'apps\ld-edit-harness\fixtures\input-targets.html') -Destination $fixtures.FullName
  Set-Status 'STEP6b dll copy DONE'

  # gate35: point the diff-corpus env at the shared runtime-testdata cache so
  # the Windows gate actually replays them instead of skipping or panicking.
  $cache = Join-Path $Root 'target\runtime-testdata'
  $env:LD_LEXICON_EDITOR_OPS = Join-Path $cache 'ld-lexicon-editor-diff.jsonl'
  if (Test-Path -LiteralPath (Join-Path $cache 'ld-utt-ops.jsonl')) {
    $env:LD_UTTERANCES_OPS = Join-Path $cache 'ld-utt-ops.jsonl'
    $env:LD_UTTERANCES_EXPECT = Join-Path $cache 'ld-utt-expected.json'
  }
  $env:LD_MIGRATE_EXPECT = Join-Path $cache 'ld-migrate-diff-expected.json'
  $env:LD_RUNTIME_EXPECT = Join-Path $cache 'ld-runtime-diff-expected.json'
  $env:LD_SUGGEST_EXPECT = Join-Path $cache 'ld-suggest-diff-expected.json'
  Invoke-Capped '07-test' 'cargo test --locked --target x86_64-pc-windows-msvc --workspace --no-fail-fast'
  Invoke-Capped '08-doc-tests' 'cargo test --locked --target x86_64-pc-windows-msvc --workspace --doc'

  Set-Status 'FINAL_GREEN'
  exit 0
}
catch {
  Set-Status "UNEXPECTED: $_"
  exit 99
}