param(
  [Parameter(Mandatory = $true)][string]$Gate,
  [Parameter(Mandatory = $true)][string]$Stage,
  [string]$Root = 'D:\project\localdictation-rust-check',
  [int]$StepTimeoutMinutes = 14
)
# Parameterized Windows Debug gate runner (improves the per-gate staging chain
# D3 kept in ld-sync-staging into one reusable script; same step order, same
# bat ERRORLEVEL discipline, same 14-minute watchdog + process-tree cleanup).
# The Mac-side orchestrator (scripts/gate_pipeline.sh) drives this over SSH;
# packaging/delivery stay in ld-package.ps1 and deliver-zip-to-team.sh.
$ErrorActionPreference = 'Continue'
$Logs = Join-Path $Stage "logs-$Gate"
$T = Join-Path $Root "target\$Gate"
$STEM = 'sherpa-onnx-v1.13.8-win-x64-shared-MT-Release-lib'
$dlls = @('onnxruntime.dll', 'onnxruntime_providers_shared.dll', 'sherpa-onnx-c-api.dll', 'sherpa-onnx-cxx-api.dll')
New-Item -ItemType Directory -Force -Path $Logs | Out-Null
function Set-Status([string]$s) { Set-Content -Path (Join-Path $Logs 'status.txt') -Value $s -Encoding ASCII }
function Stop-Tree([int]$ProcId) {
  if ($ProcId -gt 0) { & taskkill /T /F /PID $ProcId 2>&1 | Out-Null }
}
function Invoke-Capped([string]$Name, [scriptblock]$Body, [string]$LogRel) {
  Set-Status "$Name RUNNING"
  $job = Start-Process -FilePath cmd.exe -ArgumentList '/c', $Body.ToString() -PassThru -NoNewWindow -RedirectStandardOutput (Join-Path $Logs "$Name.out.log") -RedirectStandardError (Join-Path $Logs "$Name.err.log")
  if (-not $job.WaitForExit($StepTimeoutMinutes * 60 * 1000)) {
    Stop-Tree $job.Id
    Set-Content -Path (Join-Path $Logs "$Name.exit") -Value "EXITCODE=-1 TIMEOUT" -Encoding ASCII
    Set-Status "${Name}_TIMEOUT"
    throw "$Name TIMEOUT after $StepTimeoutMinutes minutes"
  }
  Set-Content -Path (Join-Path $Logs "$Name.exit") -Value "EXITCODE=$($job.ExitCode)" -Encoding ASCII
  if ($job.ExitCode -ne 0) { Set-Status "${Name}_FAIL"; throw "$Name FAIL exit=$($job.ExitCode)" }
  Set-Status "$Name DONE"
}
try {
  Set-Status 'STEP0 prebuilt-cache RUNNING'
  $srcLib = Join-Path $Root "target\canonical-gate\sherpa-onnx-prebuilt\$STEM\lib"
  $dstLib = Join-Path $T "sherpa-onnx-prebuilt\$STEM\lib"
  if (-not (Test-Path $dstLib)) {
    New-Item -ItemType Directory -Force -Path (Split-Path $dstLib) | Out-Null
    Copy-Item -LiteralPath $srcLib -Destination $dstLib -Recurse
  }
  Set-Status 'STEP0 prebuilt-cache DONE'

  Set-Status 'STEP1 vcvars RUNNING'
  $vcvars = 'C:\Program Files\Microsoft Visual Studio\2022\Community\VC\Auxiliary\Build\vcvars64.bat'
  cmd /c "call `"$vcvars`" >nul 2>&1 && set" | ForEach-Object {
    if ($_ -match '^([^=]+)=(.*)$') { Set-Item -Path ("Env:" + $matches[1]) -Value $matches[2] }
  }
  if (-not $env:INCLUDE -or -not $env:LIB) { Set-Status 'STEP1_VCVARS_FAIL'; exit 91 }
  Set-Status 'STEP1 vcvars DONE'

  Set-Location $Root
  $env:CARGO_TARGET_DIR = $T
  $q = [char]34
  Invoke-Capped '02-fmt' { "cargo fmt --all -- --check" } '02-fmt'
  Invoke-Capped '03-check' { "cargo check --workspace" } '03-check'
  Invoke-Capped '04-check-tests' { "cargo check --workspace --tests" } '04-check-tests'
  Invoke-Capped '05-test-no-run' { "cargo test --workspace --no-run" } '05-test-no-run'

  Set-Status 'STEP5b OOM retry RUNNING'
  $oom = Select-String -Path (Join-Path $Logs '05-test-no-run.err.log') -Pattern '0xc0000409|LNK1102|1455|rust_oom' -Quiet
  if ($oom) {
    Invoke-Capped '05b-test-no-run' { "cargo test --workspace --no-run" } '05b-test-no-run'
  } else { Set-Status 'STEP5b no-OOM skip' }

  Invoke-Capped '06-build-exes' { "cargo build -p ld-windows -p ld-settings -p ld-edit-harness" } '06-build-exes'
  Set-Status 'STEP6b dll copy RUNNING'
  $dbg = Join-Path $T 'debug'
  New-Item -ItemType Directory -Force -Path $dbg | Out-Null
  foreach ($d in $dlls) { Copy-Item -LiteralPath (Join-Path $dstLib $d) -Destination $dbg -Force }
  Set-Status 'STEP6b dll copy DONE'

  Invoke-Capped '07-test' { "cargo test --workspace --no-fail-fast" } '07-test'
  Invoke-Capped '08-doc-tests' { "cargo test --workspace --doc" } '08-doc-tests'

  Set-Status 'FINAL_GREEN'
  exit 0
}
catch {
  Set-Status "UNEXPECTED: $_"
  exit 99
}