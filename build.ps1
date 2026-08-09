# build.ps1 - wraps `cargo` with the MSVC toolchain located via vswhere.
#
# Usage (from repo root):
#   .\build.ps1 build
#   .\build.ps1 run
#   .\build.ps1 test
#
# It actively queries vswhere for a Visual Studio installation that has the
# MSVC x64 tools, derives the newest toolset and Windows SDK versions, sets
# the linker and LIB search path, then invokes cargo with the given args.

$ErrorActionPreference = "Stop"

$vswhere = Join-Path ${env:ProgramFiles(x86)} "Microsoft Visual Studio\Installer\vswhere.exe"
if (-not (Test-Path $vswhere)) { throw "vswhere not found at $vswhere" }

$vsPath = & $vswhere -latest -products "*" -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath | Select-Object -First 1
if (-not $vsPath) { throw "No Visual Studio installation with MSVC tools found via vswhere" }

$msvcDir = Get-ChildItem (Join-Path $vsPath "VC\Tools\MSVC") -Directory | Sort-Object Name -Descending | Select-Object -First 1
if (-not $msvcDir) { throw "No MSVC toolset under $vsPath\VC\Tools\MSVC" }
$link = Join-Path $msvcDir.FullName "bin\Hostx64\x64\link.exe"
if (-not (Test-Path $link)) { throw "link.exe not found at $link" }

$kitsRoot = "${env:ProgramFiles(x86)}\Windows Kits\10\Lib"
$sdkDir = Get-ChildItem $kitsRoot -Directory | Where-Object { Test-Path (Join-Path $_.FullName "um\x64") } | Sort-Object Name -Descending | Select-Object -First 1
if (-not $sdkDir) { throw "No Windows SDK with um\x64 libs under $kitsRoot" }

$lib = "$($msvcDir.FullName)\lib\x64;$($sdkDir.FullName)\ucrt\x64;$($sdkDir.FullName)\um\x64"
$env:LIB = $lib
$env:CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER = $link

Write-Host "==> MSVC linker: $link"
Write-Host "==> LIB: $lib"

& cargo @args
exit $LASTEXITCODE
