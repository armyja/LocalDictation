$ErrorActionPreference = 'Stop'

$name = 'sherpa-onnx-x-asr-480ms-streaming-zipformer-transducer-zh-en-punct-int8-2026-06-05'
$url = "https://github.com/k2-fsa/sherpa-onnx/releases/download/asr-models/$name.tar.bz2"
$sha256 = 'FA5F63D618E5A01526E275A358BB7772E403F84808A4769FBA52CFFD8160BF74'
$models = Join-Path (Split-Path -Parent $PSScriptRoot) 'models'
$destination = Join-Path $models $name
$required = @('tokens.txt', 'encoder.int8.onnx', 'decoder.onnx', 'joiner.int8.onnx', 'bpe.model', 'test_wavs\0.wav')

function Assert-ModelFiles([string]$folder) {
    foreach ($file in $required) {
        $path = Join-Path $folder $file
        if (-not (Test-Path -LiteralPath $path -PathType Leaf) -or (Get-Item -LiteralPath $path).Length -eq 0) {
            throw "Missing or empty model file: $path"
        }
    }
}

if (Test-Path -LiteralPath $destination) {
    Assert-ModelFiles $destination
    Write-Output $destination
    return
}

$staging = Join-Path $models ('.download-' + [Guid]::NewGuid())
New-Item -ItemType Directory -Path $staging -Force | Out-Null
try {
    $archive = Join-Path $staging "$name.tar.bz2"
    & curl.exe --fail --location --retry 2 --output $archive $url
    if ($LASTEXITCODE -ne 0) { throw 'Model download failed.' }
    if ((Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash -ne $sha256) {
        throw 'Model archive SHA-256 mismatch.'
    }

    & tar.exe -xf $archive -C $staging
    if ($LASTEXITCODE -ne 0) { throw 'Model extraction failed.' }
    $extracted = Join-Path $staging $name
    Assert-ModelFiles $extracted
    [IO.Directory]::Move($extracted, $destination)
} finally {
    Remove-Item -LiteralPath $staging -Recurse -Force
}

Write-Output $destination
