import tomllib, subprocess, re, zipfile, concurrent.futures, pathlib, sys
from pathlib import Path
p=tomllib.loads(Path('cap/apps/desktop-gpui/Cargo.lock').read_text())['package']
deps={q['source'] for q in p if q.get('source','').startswith('git+')}
deps.add('git+https://github.com/wingleeio/zed#5d1f83d9f27a19bec1fb241dc33b42238af9cf8d')
def get(dep):
    repo=dep.split('github.com/')[1].split('?')[0].split('#')[0].removesuffix('.git')
    sha=dep.split('#')[1]
    name=repo.split('/')[-1]
    d=Path('zed-cap') if name=='zed' else Path('pinned')/name
    if (d/'ready.txt').exists(): return
    d.mkdir(parents=True,exist_ok=True)
    archive=Path(name+'.zip')
    if not archive.exists() or not zipfile.is_zipfile(archive):
        subprocess.run(['curl.exe','--fail','--silent','--show-error','--location','--retry','3','--max-time','150','-o',str(archive),'https://codeload.github.com/'+repo+'/zip/'+sha],check=True)
    with zipfile.ZipFile(archive) as z:
        assert z.comment.decode()==sha,(repo,z.comment)
        for i in z.infolist():
            if i.is_dir():continue
            fn = i.filename.split('/',1)[-1]
            if not fn:continue
            path=d/fn
            if '..' in Path(fn).parts or Path(fn).is_absolute():raise ValueError(path)
            path.parent.mkdir(exist_ok=True,parents=True)
            path.write_bytes(z.read(i))
    if name=='zed':
        for patch in re.findall(r'"(apps/desktop-gpui/patches/[^"]+)"',Path('cap/scripts/prepare-gpui-dependency.sh').read_text()):
            subprocess.run(['git','-C',str(d),'apply','--unidiff-zero',str(Path('cap',patch).absolute())],check=True)
    (d/'ready.txt').write_text(sha)
    print('Ready',repo,sha,flush=True)
with concurrent.futures.ThreadPoolExecutor(10) as ex: list(ex.map(get,sorted(deps)))
