$ErrorActionPreference = "Stop"
$base = Split-Path -Parent $PSScriptRoot
$vc="C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat"
$lines = & cmd.exe /d /c "call `"$vc`" >nul && set"
foreach ($line in $lines) {
    if ($line -match '^([^=]+)=(.+)$') { [System.Environment]::SetEnvironmentVariable($matches[1],$matches[2],'Process') }
}
$env:CARGO_HOME="$PSScriptRoot\cargo-home"
$env:CARGO_TARGET_DIR="$PSScriptRoot\target"
$env:FFMPEG_DIR="$base\ffmpeg"
$env:LIBCLANG_PATH="$base\clang18"
$env:Path="$base\ffmpeg\bin;$env:Path"
$env:CARGO_BUILD_JOBS="5"
$env:CC='cl.exe'
$env:CXX='cl.exe'
$env:RUSTUP_TOOLCHAIN='stable'
$env:CARGO_TERM_COLOR='never'
Set-Location -LiteralPath $PSScriptRoot
cargo build --offline --release --bin cap-muxer -j 5
exit $LASTEXITCODE
