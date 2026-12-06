param(
  [string]$Version = "",
  [string]$OutDir = "",
  [switch]$SkipBuild,
  [switch]$SkipLauncher,
  [switch]$CanonicalNames
)

$ErrorActionPreference = "Stop"
$Root = Resolve-Path "$PSScriptRoot\.."

if ([string]::IsNullOrWhiteSpace($Version)) {
  $CargoToml = Get-Content (Join-Path $Root "Cargo.toml") -Raw
  if ($CargoToml -match '(?m)^version\s*=\s*"([^"]+)"') {
    $Version = $Matches[1]
  } else {
    $Version = "0.1.0"
  }
}
if ([string]::IsNullOrWhiteSpace($OutDir)) {
  $OutDir = Join-Path $Root "releases"
}

& (Join-Path $Root "packaging\windows\build-msi.ps1") `
  -Version $Version `
  -OutDir $OutDir `
  -SkipBuild:$SkipBuild `
  -SkipLauncher:$SkipLauncher `
  -CanonicalNames:$CanonicalNames

$SumFile = Join-Path $OutDir "SHA256SUMS.txt"
Remove-Item -Force -ErrorAction SilentlyContinue $SumFile
$Files = Get-ChildItem -Path $OutDir -File | Where-Object { $_.Name -ne "SHA256SUMS.txt" -and -not $_.Name.StartsWith(".") } | Sort-Object Name
$Lines = foreach ($F in $Files) {
  $Hash = (Get-FileHash -Path $F.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
  "$Hash  $($F.Name)"
}
Set-Content -Path $SumFile -Value $Lines -Encoding UTF8
Write-Host "Wrote $SumFile"
