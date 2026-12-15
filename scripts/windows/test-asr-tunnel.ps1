# No socket, login or configuration change. Only the ssh -G path runs.
$ErrorActionPreference = 'Stop'
$script = Join-Path $PSScriptRoot 'ld-asr-tunnel.ps1'
foreach ($address in @('192.168.15.23', '100.64.0.8', '100.127.255.254')) {
    $lines = @(& $script -Address $address -Login probe -LocalPort 19321 -AsrPort 19001 | ForEach-Object { $_.Line })
    if (@($lines -match '^(local|remote|dynamic)forward ').Count -ne 1) {throw 'unexpected forward'}
    foreach ($required in @("hostname $address", 'user probe', 'batchmode yes',
        'preferredauthentications publickey', 'exitonforwardfailure yes',
        'gatewayports no', 'localforward [127.0.0.1]:19321 [127.0.0.1]:19001')) {
        if ($lines -notcontains $required) {throw "missing $required"}
    }
    if (-not ($lines -match '^stricthostkeychecking (true|yes)$') -or
        -not ($lines -match '^updatehostkeys (false|no)$')) { throw 'host key policy' }
}
foreach ($address in @('0.0.0.0', '::1', '100.63.255.255', '100.128.0.1', 'example.org', '-G', '192.168.1.1;extra')) {
    $rejected = $false
    try { & $script -Address $address -Login probe | Out-Null } catch { $rejected = $true }
    if (-not $rejected) { throw "unexpected address accepted $address" }
}
Write-Output 'ssh -G: 3 valid profiles, 7 rejected destinations, loopback-only forward verified'
