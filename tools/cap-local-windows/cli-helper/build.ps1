. "$PSScriptRoot\env.ps1"
cargo build --release --jobs 5 --locked
if ($LASTEXITCODE) {exit $LASTEXITCODE}
if (!(Test-Path -LiteralPath "$PSScriptRoot\deps")) {
  New-Item -ItemType Directory -Path "$PSScriptRoot\deps" | Out-Null
  $gui = if ($env:CAP_LOCAL_GUI_TARGET) {$env:CAP_LOCAL_GUI_TARGET} else {"$base\t"}
  Get-ChildItem -File -LiteralPath "$gui\release\deps" | Where-Object {$_.Extension -in '.rlib','.dll','.lib'} | Copy-Item -Destination "$PSScriptRoot\deps"
}
$env:CARGO_MANIFEST_DIR=$PSScriptRoot
$env:CARGO_PKG_VERSION='0.7.1'
$env:CARGO_PKG_NAME='cap-cli'
$args0 = @('--edition=2024','--crate-name','cap_cli','main.rs','-C','opt-level=1','-C','codegen-units=5','-C','link-arg=/STACK:16777216','-L','dependency=deps','-L','dependency=target/release/deps','-L','native=../ffmpeg/lib','-o','cap-cli.exe')
$specs='cap_recording cap_timestamp cap_media_info cap_enc_ffmpeg cap_editor cap_project cap_export cap_rendering clap kameo cpal-72973eaccfec8f01 flume-6c68654951ca04c5 serde_json-56bc4d1d5f587e10 serde-74d992f0848e211f uuid-1129b722421a4bb4 tokio tracing relative_path futures tempfile scap_targets ffmpeg_next winit softbuffer'
foreach ($n in $specs.Split(' ')){
  $name=$n.Split('-')[0]
  $libbase=if ($name -in 'winit','softbuffer') {'target/release/deps'} else {'deps'}
  $pattern=if ($n -eq $name) {"lib$name-*.rlib"} else {"lib$n.rlib"}
  $file=Get-ChildItem -LiteralPath $libbase -Filter $pattern | Select-Object -First 1
  if (!$file) {
    $available=@(Get-ChildItem -LiteralPath $libbase -Filter "lib$name-*.rlib")
    if ($available.Count -eq 1) {$file=$available[0]}
  }
  if (!$file){throw "No $name"}
  if ($name -eq 'ffmpeg_next') {$name='ffmpeg'}
  $args0+=@('--extern',"$name=$($file.FullName)")
}
foreach ($f in Get-ChildItem -Path '../crates/windows_x86_64_msvc-*/lib','cargo-home/registry/src/*/windows_x86_64_msvc-*/lib' -Directory -ErrorAction Ignore) {$args0+=@('-L',"native=$($f.FullName)")}
rustc @args0 *>compile.log
$ec=$LASTEXITCODE
Get-Content compile.log | Select-Object -First 55
exit $ec
