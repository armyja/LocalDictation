param([Parameter(Mandatory = $true)][string]$ModelDir)

$ErrorActionPreference = 'Stop'
$ModelDir = (Resolve-Path -LiteralPath $ModelDir).Path
$Root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$Python = Join-Path $Root '.venv\Scripts\python.exe'
$Dist = Join-Path $Root 'dist'
$Bundle = Join-Path $Dist 'LocalDictation'
$Work = Join-Path $Root 'build\windows'
$Archive = Join-Path $Dist 'LocalDictation-Windows-x64-portable.zip'
$Extracted = Join-Path $Work "Extracted copy $([Guid]::NewGuid())"

Push-Location $Root
try {
    & $Python -m unittest discover -s tests
    if ($LASTEXITCODE -ne 0) { throw 'Unit tests failed.' }
    New-Item -ItemType Directory -Force -Path $Work | Out-Null
    & $Python -m PyInstaller --onedir --noconfirm --noupx --name LocalDictation `
        --paths $Root --workpath $Work --specpath $Work --distpath $Dist `
        --add-data "$Root\local_dictation\assets;local_dictation\assets" `
        --collect-all sherpa_onnx --collect-binaries _sounddevice_data `
        --collect-all sentencepiece --collect-data pypinyin --collect-data jieba `
        --copy-metadata sounddevice --copy-metadata keyboard `
        --python-option 'X utf8' (Join-Path $PSScriptRoot 'entry.py')
    if ($LASTEXITCODE -ne 0) { throw 'PyInstaller build failed.' }

    Push-Location (Join-Path $Root 'gui')
    try {
        & go build -ldflags '-H windowsgui' -o (Join-Path $Bundle 'LocalDictationSettings.exe') .
        if ($LASTEXITCODE -ne 0) { throw 'MyGo settings build failed.' }
        $MyGoDir = & go list -m -f '{{.Dir}}' github.com/egoist/mygo
        if ($LASTEXITCODE -ne 0) { throw 'Cannot locate MyGo license.' }
    } finally {
        Pop-Location
    }

    Copy-Item -LiteralPath $ModelDir -Destination (Join-Path $Bundle 'model') -Recurse
    Copy-Item -LiteralPath (Join-Path $Root '..\docs') -Destination $Bundle -Recurse
    Copy-Item -LiteralPath (Join-Path $Root '..\packaging\windows\licenses') -Destination $Bundle -Recurse
    $MyGoLicense = Join-Path $Bundle 'licenses\MyGo.txt'
    Copy-Item -LiteralPath (Join-Path $MyGoDir 'LICENSE') -Destination $MyGoLicense
    (Get-Item -LiteralPath $MyGoLicense).IsReadOnly = $false
    $PythonHome = & $Python -c 'import sys; print(sys.base_prefix)'
    if ($LASTEXITCODE -ne 0) { throw 'Cannot find the Python runtime.' }
    Copy-Item -LiteralPath (Join-Path $PythonHome 'LICENSE.txt') -Destination (Join-Path $Bundle 'licenses\Python.txt')
    & $Python -m zipfile -c $Archive $Bundle
    if ($LASTEXITCODE -ne 0) { throw 'ZIP creation failed.' }
    & $Python -m zipfile -t $Archive
    if ($LASTEXITCODE -ne 0) { throw 'ZIP integrity check failed.' }
    & $Python -m zipfile -e $Archive $Extracted
    if ($LASTEXITCODE -ne 0) { throw 'ZIP extraction failed.' }

    $Exe = Join-Path $Extracted 'LocalDictation\LocalDictation.exe'
    $Utf8 = [Console]::OutputEncoding
    try {
        [Console]::OutputEncoding = [Text.Encoding]::UTF8
        $Result = & $Exe --self-test
        $Result | Write-Output
        if ($LASTEXITCODE -ne 0 -or -not ($Result -match '^partial: ') -or
            -not ($Result -match '^final: .*\u661f\u671f\u4e09\s*[\u3002.]?$')) {
            throw 'Extracted executable failed offline transcription.'
        }
    } finally {
        [Console]::OutputEncoding = $Utf8
    }
    Get-FileHash -Algorithm SHA256 -LiteralPath $Archive
} finally {
    Pop-Location
    if (Test-Path -LiteralPath $Extracted) { Remove-Item -LiteralPath $Extracted -Recurse -Force }
}
