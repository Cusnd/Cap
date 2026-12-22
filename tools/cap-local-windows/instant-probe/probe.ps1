$ErrorActionPreference="Stop"
Set-Location $PSScriptRoot
$base=Split-Path $PSScriptRoot
$vc="C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat"
$lines = & cmd.exe /d /c ('call "'+$vc+'" >nul && set')
foreach ($line in $lines) {
    if ($line -match '^([^=]+)=(.+)$') { [System.Environment]::SetEnvironmentVariable($matches[1],$matches[2],'Process') }
}
$env:Path="$base\ffmpeg\bin;$base\runtime;$env:Path"
$env:RUSTUP_TOOLCHAIN='stable'
$env:LIB="$base\crates\windows_x86_64_msvc-0.52.6\lib;$base\crates\windows_x86_64_msvc-0.53.1\lib;$env:LIB"
$deps="$base\t\release\deps"
rustc --edition=2024 -L "dependency=$deps" -L "native=$base\ffmpeg\lib" --extern "anyhow=$deps\libanyhow-178093c877fdef45.rlib" --extern "cap_enc_ffmpeg=$deps\libcap_enc_ffmpeg-5565f0a1863edf72.rlib" --extern "ffmpeg=$deps\libffmpeg_next-3305b5d1b7b13784.rlib" probe.rs
if ($LASTEXITCODE) {exit $LASTEXITCODE}
New-Item -ItemType Directory -Force -Path video,audio | Out-Null
ffmpeg -v error -y -f lavfi -i testsrc2=duration=9:size=1280x720:rate=30 -c:v libx264 -g 60 -bf 0 -preset veryfast -f dash -seg_duration 2 -init_seg_name init.mp4 -media_seg_name 'segment_$Number%03d$.m4s' video/manifest.mpd
if ($LASTEXITCODE) {exit $LASTEXITCODE}
ffmpeg -v error -y -f lavfi -i sine=duration=9:sample_rate=48000 -c:a aac -f dash -seg_duration 2 -init_seg_name init.mp4 -media_seg_name 'segment_$Number%03d$.m4s' audio/manifest.mpd
if ($LASTEXITCODE) {exit $LASTEXITCODE}
foreach ($arg in 'audio','silent'){
    .\probe.exe $arg
    if ($LASTEXITCODE) {exit $LASTEXITCODE}
    $out=if ($arg -eq 'audio') {'av.mp4'} else {'silent.mp4'}
    ffprobe -v error -show_entries stream=codec_name,duration -of compact $out
    ffprobe -v error -show_entries stream=codec_name,duration -of compact prefix.mp4
    ffmpeg -v error -xerror -i $out -f null -
    if ($LASTEXITCODE) {exit $LASTEXITCODE}
}
