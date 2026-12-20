param(
  [string]$Version = "",
  [string]$OutDir = "",
  [switch]$SkipBuild,
  # Retained for callers of the former split launcher. Both packages use the unified executable.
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
} else {
  $OutDir = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutDir)
}

& (Join-Path $Root "packaging\windows\build-msi.ps1") `
  -Version $Version `
  -OutDir $OutDir `
  -SkipBuild:$SkipBuild `
  -CanonicalNames:$CanonicalNames

if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$SumFile = Join-Path $OutDir "SHA256SUMS.txt"
$Base = if ($CanonicalNames) { "prismlink" } else { "prismlink-v" + $Version.Trim().TrimStart('v', 'V') }
$Files = foreach ($Suffix in @("msi", "zip")) {
  Get-Item -LiteralPath (Join-Path $OutDir "$Base-windows-x64.$Suffix") -ErrorAction Stop
}
$Lines = foreach ($F in $Files) {
  $Hash = (Get-FileHash -LiteralPath $F.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
  "$Hash  $($F.Name)"
}
# Windows PowerShell 5.1's Set-Content -Encoding UTF8 prefixes the first hash with a BOM.
[IO.File]::WriteAllLines($SumFile, [string[]]$Lines, [Text.UTF8Encoding]::new($false))
Write-Host "Wrote $SumFile"
