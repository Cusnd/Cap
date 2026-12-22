$base=$PSScriptRoot
. "$base/cli-helper/env.ps1"
Set-Location $base
$env:TEMP=$base
$env:TMP=$base
$deps=@('tokio-a475a3a480d98151','reqwest-7c0fec2e5a382da8','serde_json-56bc4d1d5f587e10','sha2-49e864a0e60691db')
$opt=@('--edition=2024','instant_probe.rs','-L','dependency=t/release/deps','-o','instant_probe.exe')
foreach ($spec in $deps) {
    $key=$spec.Split('-')[0]
    $opt+=@('--extern',"$key=t/release/deps/lib$spec.rlib")
}
foreach ($d in Get-ChildItem 'crates/windows_x86_64_msvc-*/lib' -Directory) {$opt+=@('-L',"native=$($d.FullName)")}
foreach ($d in Get-ChildItem 't/release/build/ring-*/out' -Directory) {$opt+=@('-L',"native=$($d.FullName)")}
rustfmt --edition 2024 --config skip_children=true instant_probe.rs
rustc @opt
exit $LASTEXITCODE
