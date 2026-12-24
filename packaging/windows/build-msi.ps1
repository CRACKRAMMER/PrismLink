param(
  [string]$Version = $(if ($env:PRISMLINK_VERSION) { $env:PRISMLINK_VERSION } else { "0.1.0" }),
  [string]$OutDir = "",
  [switch]$SkipBuild,
  [switch]$CanonicalNames
)

$ErrorActionPreference = "Stop"
$Root = (Resolve-Path "$PSScriptRoot\..\..").Path
if ([string]::IsNullOrWhiteSpace($OutDir)) {
  if ($env:PRISMLINK_OUT_DIR) {
    $OutDir = $env:PRISMLINK_OUT_DIR
  } else {
    $OutDir = Join-Path $Root "releases"
  }
}

$CleanVer = $Version.Trim().TrimStart('v', 'V')
$CleanNumeric = ($CleanVer -split '[-+]')[0]
$Parts = $CleanNumeric.Split('.')
while ($Parts.Count -lt 4) { $Parts += '0' }
$MsiVersion = ($Parts[0..3] -join '.')

. (Join-Path $PSScriptRoot "runtime.ps1")
$Launcher = Join-Path $Root "apps\desktop-launcher\src-tauri\target\release\prismlink.exe"
$Relay = Join-Path $Root "target\x86_64-pc-windows-msvc\release\prismlink-relay.exe"
$TempPfxPath = $null
Push-Location $Root
try {
  if (-not $SkipBuild) {
    Write-Host "[1/4] Building Web & Desktop UI assets via pnpm..."
    & pnpm install --frozen-lockfile
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    & pnpm --filter @prismlink/web build
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    & pnpm --filter @prismlink/desktop-launcher build
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

    Write-Host "[2/4] Building unified Windows binary (prismlink.exe) + standalone relay (prismlink-relay.exe)..."
    Build-PrismWindowsRelay
    & cargo build --release --locked --manifest-path apps\desktop-launcher\src-tauri\Cargo.toml --bin prismlink --target-dir apps\desktop-launcher\src-tauri\target
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
  } else {
    if (-not (Test-Path -LiteralPath $Relay)) {
      $Relay = Join-Path $Root "target\release\prismlink-relay.exe"
    }
    Write-Host "[1/4..2/4] Reusing prebuilt Windows release binaries (-SkipBuild)..."
  }

  foreach ($ReqBin in @($Launcher, $Relay)) {
    if (-not (Test-Path $ReqBin)) {
      throw "Missing expected Windows release binary: $ReqBin"
    }
  }

  $DllStage = Join-Path $Root "target\windows-runtime-dlls"
  if (Test-Path -LiteralPath $DllStage) { Remove-Item -Recurse -Force -LiteralPath $DllStage }
  New-Item -ItemType Directory -Force -Path $DllStage | Out-Null
  $RuntimeDlls = @()
  if (-not [string]::IsNullOrWhiteSpace($env:FFMPEG_DIR)) {
    $FfBin = Join-Path $env:FFMPEG_DIR "bin"
    if (Test-Path $FfBin) {
      foreach ($Pattern in @("avcodec-*.dll", "avformat-*.dll", "avutil-*.dll", "swresample-*.dll", "swscale-*.dll")) {
        Get-ChildItem -Path $FfBin -Filter $Pattern -File -ErrorAction SilentlyContinue | ForEach-Object {
          Copy-Item $_.FullName -Destination $DllStage -Force
          $RuntimeDlls += (Join-Path $DllStage $_.Name)
        }
      }
    }
  }
  if (-not [string]::IsNullOrWhiteSpace($env:SDL3_DIR)) {
    $SdlDll = Join-Path $env:SDL3_DIR "lib\x64\SDL3.dll"
    if (Test-Path $SdlDll) {
      Copy-Item $SdlDll -Destination $DllStage -Force
      $RuntimeDlls += (Join-Path $DllStage "SDL3.dll")
    }
  }
  Test-PrismRuntime -Launcher $Launcher -Relay $Relay -Libraries $RuntimeDlls
  Write-Host ("Bundling {0} runtime DLL(s): {1}" -f $RuntimeDlls.Count, (($RuntimeDlls | ForEach-Object { Split-Path $_ -Leaf }) -join ", "))

  $DllWxs = Join-Path $DllStage "runtime-dlls.wxs"
  $DllLines = @(
    '<Wix xmlns="http://wixtoolset.org/schemas/v4/wxs">',
    '  <Fragment>',
    '    <ComponentGroup Id="RuntimeDlls" Directory="INSTALLFOLDER">'
  )
  $DllIdx = 0
  foreach ($DllPath in $RuntimeDlls) {
    $DllIdx++
    $EscPath = [System.Security.SecurityElement]::Escape($DllPath)
    $DllLines += "      <Component Id=`"RuntimeDll$DllIdx`" Guid=`"*`">"
    $DllLines += "        <File Id=`"RuntimeDllFile$DllIdx`" Source=`"$EscPath`" KeyPath=`"yes`" />"
    $DllLines += '      </Component>'
  }
  $DllLines += @(
    '    </ComponentGroup>',
    '  </Fragment>',
    '</Wix>'
  )
  [IO.File]::WriteAllLines($DllWxs, $DllLines, [System.Text.UTF8Encoding]::new($false))

  New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

  $SignPfx = $null
  $SignPw = $null
  if (-not [string]::IsNullOrWhiteSpace($env:WINDOWS_CERTIFICATE) -and -not [string]::IsNullOrWhiteSpace($env:WINDOWS_CERTIFICATE_PASSWORD)) {
    $TempPfxPath = Join-Path ([IO.Path]::GetTempPath()) ("prismlink-codesign-" + [guid]::NewGuid().ToString() + ".pfx")
    [IO.File]::WriteAllBytes($TempPfxPath, [Convert]::FromBase64String($env:WINDOWS_CERTIFICATE))
    $SignPfx = $TempPfxPath
    $SignPw = $env:WINDOWS_CERTIFICATE_PASSWORD
  } elseif (-not [string]::IsNullOrWhiteSpace($env:WINDOWS_CERT_PFX_PATH) -and -not [string]::IsNullOrWhiteSpace($env:WINDOWS_CERT_PASSWORD)) {
    $SignPfx = $env:WINDOWS_CERT_PFX_PATH
    $SignPw = $env:WINDOWS_CERT_PASSWORD
  }

  $TimestampUrl = if ($env:WINDOWS_TIMESTAMP_URL) { $env:WINDOWS_TIMESTAMP_URL } else { "https://timestamp.digicert.com" }
  $SignTool = Get-Command signtool.exe -ErrorAction SilentlyContinue
  if (-not $SignTool) {
    $KitSign = Get-ChildItem "C:\Program Files (x86)\Windows Kits\10\bin\*\x64\signtool.exe" -ErrorAction SilentlyContinue | Sort-Object FullName -Descending | Select-Object -First 1
    if ($KitSign) { $SignTool = Get-Command $KitSign.FullName }
  }

  $UseSigning = (-not [string]::IsNullOrWhiteSpace($SignPfx)) -and (Test-Path $SignPfx) -and (-not [string]::IsNullOrWhiteSpace($SignPw)) -and ($null -ne $SignTool)
  if ($UseSigning) {
    Write-Host "Signing Windows executables with Authenticode certificate..."
    foreach ($Bin in @($Launcher, $Relay)) {
      if (Test-Path $Bin) {
        & $SignTool.Source sign /f $SignPfx /p $SignPw /fd SHA256 /tr $TimestampUrl /td SHA256 $Bin
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
      }
    }
  } else {
    Write-Host "WINDOWS_CERTIFICATE / WINDOWS_CERT_PFX_PATH not configured or signtool unavailable; falling back to unsigned MSI/ZIP."
  }

  $WixArgs = @("build", "-arch", "x64", "packaging\windows\prismlink.wxs", $DllWxs, "-d", "ProductVersion=$MsiVersion", "-d", "RepoRoot=$Root", "-d", "RelayExePath=$Relay")

  if ($CanonicalNames) {
    $MsiOut = Join-Path $OutDir "prismlink-windows-x64.msi"
    $ZipOut = Join-Path $OutDir "prismlink-windows-x64.zip"
  } else {
    $MsiOut = Join-Path $OutDir "prismlink-v$CleanVer-windows-x64.msi"
    $ZipOut = Join-Path $OutDir "prismlink-v$CleanVer-windows-x64.zip"
  }

  Write-Host "[3/4] Packaging MSI installer via WiX Toolset v4 -> $MsiOut..."
  $WixArgs += @("-o", $MsiOut)
  & wix @WixArgs
  if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
  if ($UseSigning -and (Test-Path $MsiOut)) {
    & $SignTool.Source sign /f $SignPfx /p $SignPw /fd SHA256 /tr $TimestampUrl /td SHA256 $MsiOut
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
  }

  Write-Host "[4/4] Packaging portable ZIP bundle -> $ZipOut..."
  $ZipStage = Join-Path $Root "target\windows-zip-stage"
  if (Test-Path -LiteralPath $ZipStage) { Remove-Item -Recurse -Force -LiteralPath $ZipStage }
  New-Item -ItemType Directory -Force -Path $ZipStage | Out-Null
  foreach ($Bin in @($Launcher, $Relay)) {
    Copy-Item $Bin -Destination $ZipStage
  }
  foreach ($DllPath in $RuntimeDlls) {
    Copy-Item $DllPath -Destination $ZipStage
  }
  if (Test-Path "README.md") {
    Copy-Item "README.md" -Destination $ZipStage
  }
  Remove-Item -Force -ErrorAction SilentlyContinue $ZipOut
  Compress-Archive -Path "$ZipStage\*" -DestinationPath $ZipOut -CompressionLevel Optimal

  Write-Host "Created $MsiOut"
  Write-Host "Created $ZipOut"
} finally {
  if ($TempPfxPath -and (Test-Path $TempPfxPath)) {
    Remove-Item -Force -ErrorAction SilentlyContinue $TempPfxPath
  }
  Pop-Location
}
