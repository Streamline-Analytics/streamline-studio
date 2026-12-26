param(
  [Parameter(Mandatory)][string]$ReleaseDir,
  [switch]$IncludeMsi
)

$ErrorActionPreference = 'Stop'
$files = @(
  Get-Item -LiteralPath (Join-Path $ReleaseDir 'streamline-studio.exe')
  Get-Item -LiteralPath (Join-Path $ReleaseDir 'streamline.exe')
)
$installers = @('nsis/*-setup.exe')
if ($IncludeMsi) { $installers += 'msi/*.msi' }
foreach ($pattern in $installers) {
  $matchesFound = @(Get-ChildItem -Path (Join-Path $ReleaseDir "bundle/$pattern") -File)
  if ($matchesFound.Count -ne 1) { throw "Expected one installer matching $pattern" }
  $files += $matchesFound
}

foreach ($file in $files) {
  $signature = Get-AuthenticodeSignature -LiteralPath $file.FullName
  if ($signature.Status -ne 'Valid' -or !$signature.TimeStamperCertificate) {
    throw "Missing or invalid timestamped signature on $($file.Name) ($($signature.Status))"
  }
  Write-Host "Verified timestamped signature on $($file.Name)"
}
