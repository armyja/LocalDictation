# Windows PowerShell 5.1, desktop SAPI. Write only the authored test set to
# a new folder. No microphone, default audio output or model downloads.
param([string]$OutputDirectory = $env:LD_REPAIR_SAMPLES)
$ErrorActionPreference = 'Stop'
if (-not $OutputDirectory -or $OutputDirectory -notmatch '^[A-Za-z]:[\\/]') {
    throw 'Set LD_REPAIR_SAMPLES to a new absolute directory on a local drive.'
}
$destination = [System.IO.Path]::GetFullPath($OutputDirectory)
if (Test-Path -LiteralPath $destination) { throw 'A new output directory is required.' }
$source = Join-Path $PSScriptRoot '..\..\apps\ld-windows\src\app\repair\cases.tsv'
$rows = Get-Content -Encoding UTF8 -LiteralPath $source
Add-Type -AssemblyName System.Speech
$format = New-Object System.Speech.AudioFormat.SpeechAudioFormatInfo(
    16000, [System.Speech.AudioFormat.AudioBitsPerSample]::Sixteen,
    [System.Speech.AudioFormat.AudioChannel]::Mono)
$synth = New-Object System.Speech.Synthesis.SpeechSynthesizer
try {
    $voice = $synth.GetInstalledVoices() | Where-Object {
        $_.Enabled -and $_.VoiceInfo.Name -match 'Huihui' -and $_.VoiceInfo.Culture.Name -eq 'zh-CN'
    } | Select-Object -First 1
    if (-not $voice) { throw 'The offline zh-CN Huihui desktop voice is not installed.' }
    $synth.SelectVoice($voice.VoiceInfo.Name)
    $synth.Rate = 0
    New-Item -ItemType Directory -Path $destination | Out-Null
    $i = 0
    foreach ($row in $rows) {
        if ($row.StartsWith('#')) { continue }
        $fields = $row.Split([char]9)
        if ($fields.Length -ne 3) { throw 'Malformed speech repair fixture.' }
        $file = Join-Path $destination "$i.wav"
        if (Test-Path -LiteralPath $file) { throw 'Refusing to overwrite an existing sample.' }
        $synth.SetOutputToWaveFile($file, $format)
        $synth.Speak($fields[1])
        $synth.SetOutputToNull()
        $i++
    }
    Write-Output "offline_wave_files=$i"
} finally {
    $synth.Dispose()
}
