<#
.SYNOPSIS
  Registers Streamline Studio in Power BI Desktop's External Tools ribbon.
.DESCRIPTION
  Writes streamline-studio.pbitool.json to:
    %CommonProgramW6432%\Microsoft Shared\Power BI Desktop\External Tools\
  Prefers a machine-wide Program Files install for multi-user safety. Pass -AllowUserPath
  to explicitly register a per-user %LOCALAPPDATA% binary on a single-user workstation.
#>
param(
  [string]$ExePath = "",
  [switch]$AllowUserPath
)

$ErrorActionPreference = "Stop"

if ([string]::IsNullOrWhiteSpace($ExePath)) {
  # Installers retain Tauri's binary name. Only the portable ZIP renames it.
  $pf = Join-Path $env:ProgramFiles "Streamline Studio\streamline-studio.exe"
  $local = Join-Path $env:LOCALAPPDATA "Streamline Studio\streamline-studio.exe"
  if (Test-Path -LiteralPath $pf -PathType Leaf) {
    $ExePath = $pf
  } elseif (Test-Path -LiteralPath $local -PathType Leaf) {
    if (-not $AllowUserPath) {
      Write-Error "Found per-user install at '$local'. On multi-user Windows hosts, registering a user-writable binary in machine-wide CommonProgramFiles is unsafe. Re-run with -AllowUserPath on a single-user PC, or install Streamline Studio under Program Files."
      exit 1
    }
    $ExePath = $local
  } else {
    Write-Error "Could not locate 'streamline-studio.exe'. Pass -ExePath <full-path-to-exe>."
    exit 1
  }
}

if (-not (Test-Path -LiteralPath $ExePath -PathType Leaf)) {
  Write-Error "Executable not found at '$ExePath'."
  exit 1
}

$commonFiles = if ($env:CommonProgramW6432) { $env:CommonProgramW6432 } else { $env:CommonProgramFiles }
$targetDir = Join-Path $commonFiles "Microsoft Shared\Power BI Desktop\External Tools"
if (-not (Test-Path -LiteralPath $targetDir)) {
  New-Item -ItemType Directory -Path $targetDir -Force | Out-Null
}

$manifest = [ordered]@{
  version     = "1.0.0"
  name        = "Streamline Studio"
  description = "Pure-Rust DAX Studio, VertiPaq Analyzer (.vpax), Server Timings & 13-Engine SQL Studio"
  path        = (Resolve-Path -LiteralPath $ExePath).Path
  arguments   = '--server "%server%" --database "%database%"'
}

$dest = Join-Path $targetDir "streamline-studio.pbitool.json"
$json = $manifest | ConvertTo-Json -Depth 4
[System.IO.File]::WriteAllText($dest, $json, [System.Text.UTF8Encoding]::new($false))
Write-Host "Registered Streamline Studio External Tool at: $dest" -ForegroundColor Green
Write-Host "Restart Power BI Desktop to see Streamline Studio in the External Tools ribbon."
