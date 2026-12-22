import subprocess,tomllib
from pathlib import Path
base=Path(__file__).resolve().parent
cfg=base/'cap/apps/desktop-gpui/.cargo/config.toml'
for f in ['proptest','proptest-macro']:
    p=base/'pinned/proptest'/f/'Cargo.toml'
    s=p.read_text()
    if 'workspace = "' not in s:
        p.write_text(s.replace('[package]',f'[package]\nworkspace = "{p.parent.parent.resolve().as_posix()}"'),newline='\n')
for repo,packages in tomllib.loads((base/'patches.toml.in').read_text())['patch'].items():
    dest=base/'gitsrc'/repo.split('/')[-1]
    dest.mkdir(parents=True,exist_ok=True)
    for name,package in packages.items():
        folder=Path(package['path'].replace('@BASE@',base.as_posix()))
        (folder/'.cargo-checksum.json').write_text('{"files":{},"package":null}')
        if not (dest/name).exists():
            subprocess.run(['cmd.exe','/d','/c','mklink','/J',str(dest/name),str(folder)], check=True)
for d in [cfg,base/'muxer/.cargo/config.toml']:
    d.parent.mkdir(parents=True,exist_ok=True)
    d.write_text((base/'config.toml.in').read_text().replace('@BASE@',base.as_posix()),newline='\n')
