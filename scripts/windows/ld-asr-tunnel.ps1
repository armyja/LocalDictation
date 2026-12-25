# Local-only client forwarding. Without -Connect, ssh -G only evaluates options.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Address,
    [Parameter(Mandatory)][ValidatePattern('^[A-Za-z0-9_][A-Za-z0-9_.-]{0,63}$')][string]$Login,
    [ValidateRange(1,65535)][int]$SshPort = 22,
    [ValidateRange(1,65535)][int]$AsrPort = 8766,
    [ValidateRange(1,65535)][int]$LocalPort = 18766,
    [switch]$Connect
)
$ErrorActionPreference = 'Stop'
$ip = [System.Net.IPAddress]::Parse($Address)
$octets = $ip.GetAddressBytes()
if ($octets.Length -ne 4 -or $ip.ToString() -cne $Address -or -not (
        ($octets[0] -eq 192 -and $octets[1] -eq 168) -or
        ($octets[0] -eq 100 -and $octets[1] -ge 64 -and $octets[1] -le 127)
    )) {
    throw 'Specify an IPv4 address in 192.168.0.0/16 or 100.64.0.0/10.'
}
$ssh = Join-Path $env:SystemRoot 'System32\OpenSSH\ssh.exe'
if (-not (Test-Path -LiteralPath $ssh -PathType Leaf)) {
    throw 'Windows OpenSSH client is required.'
}
# No inherited forwards, remote commands, proxy commands or control sockets.
# Use existing user keys/agent and previously verified known_hosts entries.
$options = @(
    '-F', 'none', '-4', '-N', '-T',
    '-o', 'BatchMode=yes', '-o', 'PreferredAuthentications=publickey',
    '-o', 'StrictHostKeyChecking=yes', '-o', 'UpdateHostKeys=no',
    '-o', 'GatewayPorts=no', '-o', 'ExitOnForwardFailure=yes',
    '-o', 'ForwardAgent=no', '-o', 'ForwardX11=no',
    '-o', 'ServerAliveInterval=15', '-o', 'ServerAliveCountMax=3',
    '-o', 'ConnectTimeout=10',
    '-p', "$SshPort", '-l', $Login,
    '-L', "127.0.0.1:$($LocalPort):127.0.0.1:$AsrPort", $Address
)
if ($Connect) {
    & $ssh @options
} else {
    & $ssh -G @options | Select-String -Pattern '^(hostname|user|port|localforward|remoteforward|dynamicforward|stricthostkeychecking|batchmode|gatewayports|exitonforwardfailure|preferredauthentications|updatehostkeys|forwardagent|forwardx11) '
}
if ($LASTEXITCODE -ne 0) { throw "OpenSSH exited with code $LASTEXITCODE" }
