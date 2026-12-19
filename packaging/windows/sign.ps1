<#
.SYNOPSIS
  Authenticode-sign files with signtool and a certificate file (local use).

.DESCRIPTION
  A local tool for signing with a certificate file, for someone building their own installer:
    WINDOWS_CERTIFICATE_PFX (base64 .pfx; WINDOWS_CERTIFICATE is the older name),
    WINDOWS_CERTIFICATE_PASSWORD
  Without them it prints a warning and leaves the files unsigned (exit code 0), so local builds
  still produce installers.

  The release workflow does NOT use this script. Releases are signed with Azure Artifact Signing
  through GitHub OIDC, with no stored secret, by .github/actions/windows-sign (docs/releasing.md).

  Optional overrides: WINDOWS_TIMESTAMP_URL, SIGNTOOL (path to signtool.exe).

.EXAMPLE
  pwsh packaging/windows/sign.ps1 dist/transit.exe dist/transit.msi
#>
param(
  [Parameter(Mandatory = $true, ValueFromRemainingArguments = $true)]
  [string[]] $Files
)
$ErrorActionPreference = 'Stop'

function Write-Warn([string] $Message) {
  if ($env:GITHUB_ACTIONS) { Write-Output "::warning::$Message" } else { Write-Warning $Message }
}

function Find-SignTool {
  if ($env:SIGNTOOL) { return $env:SIGNTOOL }
  $onPath = Get-Command signtool.exe -ErrorAction SilentlyContinue
  if ($onPath) { return $onPath.Source }
  $kits = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
  $found = Get-ChildItem -Path $kits -Recurse -Filter signtool.exe -ErrorAction SilentlyContinue |
    Where-Object { $_.FullName -match '\\x64\\signtool\.exe$' } |
    Sort-Object FullName -Descending | Select-Object -First 1
  if (-not $found) { throw 'signtool.exe not found (install the Windows SDK)' }
  return $found.FullName
}

function Invoke-SignTool([string[]] $Arguments) {
  & $script:SignTool @Arguments
  if ($LASTEXITCODE -ne 0) { throw "signtool $($Arguments[0]) failed with exit code $LASTEXITCODE" }
}

$Files = $Files | ForEach-Object { (Resolve-Path $_).Path }
$pfxBase64 = if ($env:WINDOWS_CERTIFICATE_PFX) { $env:WINDOWS_CERTIFICATE_PFX } else { $env:WINDOWS_CERTIFICATE }
$haveCert = [bool]$pfxBase64

if (-not $haveCert) {
  Write-Warn "WINDOWS_CERTIFICATE_PFX not set: leaving unsigned: $($Files -join ', ')"
  exit 0
}

$script:SignTool = Find-SignTool
$common = @('sign', '/v', '/fd', 'SHA256', '/td', 'SHA256', '/d', 'transit', '/du', 'https://github.com/transit-audio/transit')
$tmp = Join-Path ([IO.Path]::GetTempPath()) "transit-sign-$PID"
New-Item -ItemType Directory -Force -Path $tmp | Out-Null

try {
  Write-Output "Signing with WINDOWS_CERTIFICATE_PFX: $($Files -join ', ')"
  $pfx = Join-Path $tmp 'cert.pfx'
  [IO.File]::WriteAllBytes($pfx, [Convert]::FromBase64String($pfxBase64))
  $ts = if ($env:WINDOWS_TIMESTAMP_URL) { $env:WINDOWS_TIMESTAMP_URL } else { 'http://timestamp.digicert.com' }
  $signArgs = $common + @('/tr', $ts, '/f', $pfx)
  if ($env:WINDOWS_CERTIFICATE_PASSWORD) { $signArgs += @('/p', $env:WINDOWS_CERTIFICATE_PASSWORD) }
  Invoke-SignTool ($signArgs + $Files)
  Invoke-SignTool (@('verify', '/pa', '/v') + $Files)
}
finally {
  Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}
