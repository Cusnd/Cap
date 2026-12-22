param([string]$Mode="build",[int]$Jobs=13)
$ErrorActionPreference="Stop"
$base=$PSScriptRoot
$vc="C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat"
$lines = & cmd.exe /d /c "call `"$vc`" >nul && set"
foreach ($line in $lines) {
    if ($line -match '^([^=]+)=(.+)$') { [System.Environment]::SetEnvironmentVariable($matches[1],$matches[2],'Process') }
}
$env:CARGO_TARGET_DIR="$base\t"
$env:FFMPEG_DIR="$base\ffmpeg"
$env:LIBCLANG_PATH="$base\clang18"
$env:CMAKE_POLICY_VERSION_MINIMUM='3.5'
$env:CMAKE_GENERATOR='Ninja'
$env:ORT_DYLIB_PATH="$base\runtime\onnxruntime.dll"
$env:Path="$base\ffmpeg\bin;$base\runtime;$env:Path"
$env:CARGO_PROFILE_RELEASE_LTO='off'
$env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS='32'
$env:CARGO_PROFILE_RELEASE_OPT_LEVEL='2'
$env:CARGO_BUILD_JOBS="$Jobs"
$env:CARGO_PROFILE_RELEASE_DEBUG='0'
$env:CC='cl.exe'
$env:CXX='cl.exe'
$env:RUSTUP_TOOLCHAIN='stable'
$env:CMAKE_BUILD_PARALLEL_LEVEL='5'
$env:CARGO_TERM_COLOR='never'
Set-Location "$base\cap\apps\desktop-gpui"
Get-Command link.exe,cl.exe,cmake,ninja | Select-Object -Property Name,Source | Format-Table
Get-Date -Format 'o'
if ($Mode -eq "meta") {cargo metadata --offline --format-version=1 --filter-platform x86_64-pc-windows-msvc > "$base\meta.json" }
else {cargo $Mode --release --bin cap-gpui --offline --locked --keep-going }
$rc=$LASTEXITCODE
Get-Date -Format 'o'
exit $rc

