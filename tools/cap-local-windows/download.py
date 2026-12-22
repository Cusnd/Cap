import concurrent.futures, sys, os, subprocess, tomllib, hashlib, tarfile, io, time, json, urllib.request, re
from pathlib import Path
app=Path('cap/apps/desktop-gpui')
p=tomllib.loads((app/'Cargo.lock').read_text())['package']
src=Path('crates')
src.mkdir(exist_ok=True)
def download(q):
    name,ver,sha=q['name'],q['version'],q['checksum']
    base=name+'-'+ver
    dst=src/base
    marker=dst/'.cargo-checksum.json'
    if marker.exists():return
    for i in range(4):
        try:
            url='https://static.crates.io/crates/'+name+'/'+base+'.crate' if i%2==0 else 'https://static.crates.io/crates/'+name+'/'+ver+'/download'
            with urllib.request.urlopen(url,timeout=32) as resp: data=resp.read()
            if hashlib.sha256(data).hexdigest()!=sha:raise ValueError('Bad checksum')
            with tarfile.open(fileobj=io.BytesIO(data),mode='r:gz') as tar:
                for m in tar:
                    if not m.isfile():continue
                    path=Path(m.name)
                    if path.is_absolute() or path.parts[0]!=base or '..' in path.parts:raise ValueError(path)
                    fn=src/path
                    fn.parent.mkdir(exist_ok=True,parents=True)
                    fn.write_bytes(tar.extractfile(m).read())
            marker.write_text(json.dumps({'files':{},'package':sha}))
            return
        except Exception as e:
            if i in (0,3):print('try',i,base,str(e)[:100],flush=True)
            time.sleep(1+i)
    return base
todo=[q for q in p if q.get('source','').startswith('registry')]
print('Starting',len(todo),flush=True)
with concurrent.futures.ThreadPoolExecutor(18) as ex:
    fs=[ex.submit(download,q) for q in todo]
    failed=[]
    for i,f in enumerate(concurrent.futures.as_completed(fs)):
        if f.result():failed.append(f.result())
        if i%50==0:print('done',i,'failed',len(failed),flush=True)
    print('failed',failed,flush=True)
