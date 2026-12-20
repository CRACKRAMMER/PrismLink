# SPDX-License-Identifier: MPL-2.0
# Run in a fresh PowerShell process. No build, signing keys or Windows SDK needed.
$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot '../packaging/windows/runtime.ps1')

function Assert-Rejected([scriptblock]$Action, [string]$ExpectedMessage) {
  try { & $Action } catch {
    if ($_.Exception.Message -notlike "*$ExpectedMessage*") { throw }
    return
  }
  throw "Expected failure containing $ExpectedMessage"
}

function Test-ImportChecks {
  function Find-PrismImportTool { 'fixture' }
  function Get-PrismImports($Tool, $Binary) {
    switch ($Binary) {
      'app.exe' { 'SDL3.dll'; 'avcodec-62.dll' }
      'avcodec-62.dll' { 'swresample-6.dll' }
      'old.exe' { 'VCRUNTIME140.dll' }
      'empty.exe' { return }
      default { 'KERNEL32.dll' }
    }
  }
  $Media = @('sdl3.DLL', 'avcodec-62.dll', 'swresample-6.dll')
  Test-PrismRuntime -Relay relay.exe -Launcher app.exe -Libraries $Media
  Assert-Rejected { Test-PrismRuntime relay.exe app.exe } 'SDL3.dll'
  Assert-Rejected { Test-PrismRuntime relay.exe app.exe @('SDL3.dll', 'avcodec-61.dll') } 'avcodec-62.dll'
  Assert-Rejected { Test-PrismRuntime relay.exe app.exe @('SDL3.dll', 'avcodec-62.dll') } 'swresample-6.dll'
  Assert-Rejected { Test-PrismRuntime -Relay old.exe } 'VCRUNTIME140.dll'
  Assert-Rejected { Test-PrismRuntime -Relay empty.exe } 'Cannot read'
  'Runtime checks passed'
}

function Test-CompilerFlags {
  $Names = @('CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS', 'RUSTFLAGS', 'CARGO_ENCODED_RUSTFLAGS')
  $Saved = @{}
  foreach ($Name in $Names) { $Saved[$Name] = [Environment]::GetEnvironmentVariable($Name) }
  $OldStatus = $global:LASTEXITCODE
  function cargo {
    if ($args -notcontains 'x86_64-pc-windows-msvc' -or $args -notcontains 'prismlink-relay' -or
        [Environment]::GetEnvironmentVariable($Name) -ne $ExpectedFlags) {
      throw 'Incorrect relay build flags'
    }
    $global:LASTEXITCODE = $Status
  }
  try {
    foreach ($Name in $Names) { Remove-Item "Env:$Name" -ErrorAction SilentlyContinue }
    $Name = $Names[0]
    $ExpectedFlags = '-Ctarget-feature=+crt-static'
    $Status = 0
    Build-PrismWindowsRelay
    if (Test-Path "Env:$Name") { throw "Unexpected $Name after a clean build" }
    foreach ($Name in $Names) {
      $Previous = '-Cdebuginfo=0'
      [Environment]::SetEnvironmentVariable($Name, $Previous)
      $Separator = if ($Name -eq 'CARGO_ENCODED_RUSTFLAGS') { [char]31 } else { ' ' }
      $ExpectedFlags = $Previous + $Separator + '-Ctarget-feature=+crt-static'
      $Status = 0
      Build-PrismWindowsRelay
      $Status = 17
      Assert-Rejected { Build-PrismWindowsRelay } 'exit 17'
      if ([Environment]::GetEnvironmentVariable($Name) -ne $Previous) { throw "$Name leaked to the launcher" }
    }
  } finally {
    foreach ($Name in $Names) {
      if ($null -eq $Saved[$Name]) { Remove-Item "Env:$Name" -ErrorAction SilentlyContinue }
      else { [Environment]::SetEnvironmentVariable($Name, $Saved[$Name]) }
    }
    $global:LASTEXITCODE = $OldStatus
  }
  'Relay build isolation checks passed'
}

Test-ImportChecks
Test-CompilerFlags

function Test-PackageWrapper {
  $Temp = Join-Path ([IO.Path]::GetTempPath()) ("PrismLink wrapper " + [guid]::NewGuid())
  $OldStatus = $global:LASTEXITCODE
  try {
    $Bin = New-Item -ItemType Directory -Path "$Temp/scripts" -Force
    $Tools = New-Item -ItemType Directory -Path "$Temp/packaging/windows" -Force
    $Out = New-Item -ItemType Directory -Path "$Temp/output directory" -Force
    $Wrapper = Join-Path $Bin.FullName 'package-local.ps1'
    Copy-Item (Join-Path $PSScriptRoot 'package-local.ps1') $Wrapper
    $Child = Join-Path $Tools.FullName 'build-msi.ps1'
    $Manifest = Join-Path $Out.FullName 'SHA256SUMS.txt'
    Set-Content $Manifest 'previous checksums'
    Set-Content $Child 'exit 13'
    & $Wrapper -Version '1.2.3' -OutDir $Out.FullName -SkipBuild
    if ($LASTEXITCODE -ne 13 -or (Get-Content $Manifest) -ne 'previous checksums') {
      throw 'Failed child build was reported as a successful package'
    }

    Set-Content $Child 'exit 0'
    Set-Content (Join-Path $Out.FullName 'unrelated.zip') 'old'
    foreach ($Canonical in @($false, $true)) {
      $Base = if ($Canonical) { 'prismlink' } else { 'prismlink-v1.2.3' }
      foreach ($Type in @('msi', 'zip')) {
        Set-Content (Join-Path $Out.FullName "$Base-windows-x64.$Type") $Type
      }
      & $Wrapper -Version 'v1.2.3' -OutDir $Out.FullName -SkipBuild -CanonicalNames:$Canonical
      $Bytes = [IO.File]::ReadAllBytes($Manifest)
      if ($Bytes.Length -lt 3 -or [BitConverter]::ToString($Bytes, 0, 3) -eq 'EF-BB-BF') {
        throw 'The checksum manifest must start with a hash, without a UTF-8 BOM'
      }
      $Lines = @(Get-Content $Manifest)
      if ($LASTEXITCODE -ne 0 -or $Lines.Count -ne 2 -or
          -not $Lines[0].EndsWith("  $Base-windows-x64.msi") -or
          -not $Lines[1].EndsWith("  $Base-windows-x64.zip")) {
        throw 'The manifest must contain only the current Windows installer and portable ZIP'
      }
    }
  } finally {
    $global:LASTEXITCODE = $OldStatus
    if (Test-Path -LiteralPath $Temp) { Remove-Item -LiteralPath $Temp -Recurse -Force }
  }
  'Package wrapper checks passed'
}

Test-PackageWrapper
