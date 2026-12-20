# Build only the standalone relay with a static CRT. Keep the desktop target and
# host-side build scripts on the runtime expected by their native dependencies.
function Build-PrismWindowsRelay {
  $FlagName = 'CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS'
  $Separator = ' '
  if ($null -ne $env:CARGO_ENCODED_RUSTFLAGS) {
    $FlagName = 'CARGO_ENCODED_RUSTFLAGS'
    $Separator = [char]31
  } elseif ($null -ne $env:RUSTFLAGS) {
    $FlagName = 'RUSTFLAGS'
  }
  $Previous = [Environment]::GetEnvironmentVariable($FlagName)
  $Flags = if ($Previous) { $Previous + $Separator } else { '' }
  try {
    [Environment]::SetEnvironmentVariable($FlagName, $Flags + '-Ctarget-feature=+crt-static')
    & cargo build --release --locked --bin prismlink-relay --target x86_64-pc-windows-msvc --target-dir target
    if ($LASTEXITCODE -ne 0) { throw "Windows relay build failed (exit $LASTEXITCODE)" }
  } finally {
    if ($null -eq $Previous) {
      Remove-Item "Env:$FlagName" -ErrorAction SilentlyContinue
    } else {
      [Environment]::SetEnvironmentVariable($FlagName, $Previous)
    }
  }
}

# Inspect the actual executables and their media libraries before either packager runs.
function Find-PrismImportTool {
  foreach ($Name in @("llvm-readobj", "dumpbin")) {
    $Tool = Get-Command $Name -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($Tool) { return $Tool.Source }
  }
  # A normal PowerShell prompt does not include the Visual Studio developer PATH.
  if (${env:ProgramFiles(x86)}) {
    $VsWhere = Join-Path ${env:ProgramFiles(x86)} "Microsoft Visual Studio\Installer\vswhere.exe"
    if (Test-Path -LiteralPath $VsWhere) {
      $Tool = & $VsWhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -find 'VC\Tools\MSVC\*\bin\Hostx64\x64\dumpbin.exe' |
        Sort-Object -Descending | Select-Object -First 1
      if ($Tool) { return $Tool }
    }
  }
  throw "Install the Visual Studio C++ tools or add llvm-readobj to PATH to check Windows runtime dependencies."
}

function Get-PrismImports([string]$Tool, [string]$Binary) {
  if ([IO.Path]::GetFileNameWithoutExtension($Tool) -eq 'llvm-readobj') {
    $Output = & $Tool --coff-imports $Binary
    $MachinePattern = '^Format: COFF-x86-64\s*$'
    $ImportPattern = '^\s+Name: (\S+\.dll)\s*$'
  } else {
    $Output = & $Tool /NOLOGO /HEADERS /DEPENDENTS $Binary
    $MachinePattern = '^\s*8664\s+.*\(x64\)'
    $ImportPattern = '^\s+(\S+\.dll)\s*$'
  }
  if ($LASTEXITCODE -ne 0 -or -not ($Output -match $MachinePattern)) {
    throw "Expected a Windows x64 binary: $Binary"
  }
  foreach ($Line in $Output) {
    if ($Line -match $ImportPattern) { $Matches[1] }
  }
}

function Test-PrismRuntime([string]$Relay, [string]$Launcher, [string[]]$Libraries = @()) {
  $Tool = Find-PrismImportTool
  $Names = @($Libraries | ForEach-Object { [IO.Path]::GetFileName($_) })
  $Binaries = @($Relay) + $Libraries
  if ($Launcher) { $Binaries += $Launcher }
  foreach ($Binary in $Binaries) {
    $Imports = @(Get-PrismImports $Tool $Binary)
    if (-not $Imports.Count) { throw "Cannot read imported DLLs for $Binary" }
    foreach ($Dll in $Imports) {
      if ($Dll -match '^(SDL3|(?:avcodec|avformat|avutil|avfilter|avdevice|swresample|swscale)-[0-9]+)\.dll$' -and $Dll -notin $Names) {
        throw "Missing $Dll required by $Binary. Check FFMPEG_DIR and SDL3_DIR against the build."
      }
      if ($Binary -eq $Relay -and $Dll -match '^(vcruntime|msvcp|concrt)14.*\.dll$') {
        throw "The standalone relay imports $Dll. Rebuild it with the static CRT (omit -SkipBuild)."
      }
    }
  }
}
