<#
.SYNOPSIS
  Fails unless every given file carries a valid, trusted, timestamped Authenticode signature.

.DESCRIPTION
  Two independent checks per file:
    1. `signtool verify /pa /tw`: the signature chains to a root Windows trusts for code signing
       (the policy SmartScreen and the installer prompt use); /tw warns on a missing timestamp, and
       any exit code but 0 (a warning is 2) fails the file.
    2. Get-AuthenticodeSignature: Status is Valid and a timestamp certificate is present.
  A file must pass both; any failure throws.

  With -RequireAll <folder>, every .exe, .dll and .msi under that folder is checked too: a
  binary added to the package later cannot ship unsigned without this failing.

.EXAMPLE
  pwsh .github/actions/windows-sign/verify.ps1 transit.exe,transit.msi
  pwsh .github/actions/windows-sign/verify.ps1 -RequireAll dist/transit-v0.8.0-windows-x86_64
#>
param(
  [Parameter(Position = 0)]
  [string[]] $Files = @(),
  [string] $RequireAll = ''
)
$ErrorActionPreference = 'Stop'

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

$all = @($Files | Where-Object { $_ } | ForEach-Object { (Resolve-Path -LiteralPath $_).Path })
if ($RequireAll) {
  if (-not (Test-Path -LiteralPath $RequireAll -PathType Container)) { throw "Folder not found: $RequireAll" }
  $all += @(Get-ChildItem -LiteralPath $RequireAll -Recurse -File |
    Where-Object { $_.Extension -in '.exe', '.dll', '.msi' } | ForEach-Object { $_.FullName })
}
$all = @($all | Sort-Object -Unique)
if (-not $all) { throw 'No files to verify.' }

$signtool = Find-SignTool
$failed = @()
foreach ($f in $all) {
  & $signtool verify /pa /tw /v $f
  $rc = $LASTEXITCODE
  $sig = Get-AuthenticodeSignature -LiteralPath $f
  $subject = if ($sig.SignerCertificate) { $sig.SignerCertificate.Subject } else { '(none)' }
  $stamped = [bool]$sig.TimeStamperCertificate
  Write-Output "verify: $f"
  Write-Output "  signtool exit $rc; status $($sig.Status); timestamped $stamped; signer $subject"
  if ($rc -ne 0 -or $sig.Status -ne 'Valid' -or -not $stamped) { $failed += $f }
}
if ($failed) {
  throw "Signature check failed for $($failed.Count) file(s): $($failed -join ', ')"
}
Write-Output "All $($all.Count) file(s) carry a valid, trusted, timestamped signature."
