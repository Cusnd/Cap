import http.server, hashlib, os, json, re, tempfile, threading, subprocess, urllib.parse, sys
from pathlib import Path

root=Path(__file__).resolve().parent
os.chdir(root)
class Fixture(http.server.BaseHTTPRequestHandler):
    def log_message(self,*args): pass
    def reply(self,code,body=None,headers=None):
        data=json.dumps(body).encode() if body is not None else b''
        self.send_response(code)
        self.send_header('Content-Type','application/json')
        self.send_header('Content-Length',str(len(data)))
        for k,v in (headers or {}).items(): self.send_header(k,v)
        self.end_headers()
        if data:self.wfile.write(data)
    def handle_one(self):
        h=self.headers
        auth=h.get('Authorization')
        assert auth in ['Bearer fixture-only','Bearer fixture-refreshed']
        body=self.rfile.read(int(h.get('Content-Length','0')))
        p=urllib.parse.urlparse(self.path)
        if self.command=='GET' and p.path=='/drive/v3/files':
            assert 'capLocalRoot' in urllib.parse.unquote_plus(p.query)
            if state['mode']=='refresh' and not state['refreshed']:
                state['refreshed']=True
                self.reply(401)
                return
            if state['mode']=='refresh':assert auth=='Bearer fixture-refreshed'
            self.reply(200,{'files':[] if state['mode']=='public' else [{'id':'folder_id'}]})
        elif self.command=='POST' and p.path=='/drive/v3/files':
            info=json.loads(body);assert info['name']=='Cap Local' and info['mimeType'].endswith('folder')
            self.reply(200,{'id':'folder_id'})
        elif self.command=='POST' and p.path=='/upload/drive/v3/files':
            assert "uploadType=resumable" in p.query
            info=json.loads(body)
            assert info['parents']==['folder_id'] and info['name']=='demo.mp4'
            state['data']=bytearray()
            state['sessions']+=1
            self.reply(200,None,{'Location':f'{origin}/upload/drive/v3/session'})
        elif self.command=='PUT' and p.path=='/upload/drive/v3/session':
            cr=h['Content-Range']
            store=state['data']
            if cr.startswith('bytes */'):
                state['probe']+=1
                self.reply(308,None,{'Range':f'bytes=0-{len(store)-1}'} if len(store) else {})
                return
            a,b,n=re.fullmatch(r'bytes (\d+)-(\d+)/(\d+|\*)',cr).groups()
            assert int(a)==len(store) and int(b)-int(a)+1==len(body)
            if state['mode']=='expired' and state['sessions']==1:
                self.reply(404)
                return
            if state['mode']=='recover' and not state['lost']:
                state['lost']=True
                store.extend(body[:len(body)//2])
                self.reply(503)
                return
            store.extend(body)
            if n=='*' or len(store)<int(n):
                assert len(body)%(256*1024)==0
                if n=='*':state['live']+=len(body)
                self.reply(308,None,{'Range':f'bytes=0-{len(store)-1}'})
                received.set()
            else:
                assert len(store)==int(n)
                state['committed']=True
                sha=hashlib.sha256(store).hexdigest()
                self.reply(200,{'id':'synthetic_id','size':str(len(store)), 'sha256Checksum': '1'*64 if state['mode']=='corrupt' else sha})
        elif self.command=='GET' and p.path=='/drive/v3/files/synthetic_id':
            assert state['permission']==1
            self.reply(200,{'id':'synthetic_id','webViewLink':'https://drive.google.com/file/d/synthetic_id/view?resourcekey=from-share'})
        elif self.command=='POST' and p.path=='/drive/v3/files/synthetic_id/permissions':
            assert state['committed']
            assert json.loads(body)=={'type':'anyone','role':'reader','allowFileDiscovery':False}
            state['permission']+=1
            if state['mode']=='denied':self.reply(403,{'error':{'errors':[{'reason':'domainPolicy'}]}})
            else:self.reply(200,{'type':'anyone','role':'reader','allowFileDiscovery':False,'id':'viewer'})
        else: raise AssertionError((self.command,self.path))
    do_POST=do_GET=do_PUT=handle_one

server=http.server.HTTPServer(('127.0.0.1',0),Fixture)
origin=f'http://127.0.0.1:{server.server_port}'
src=Path('cap/apps/desktop-gpui/src/drive_api.rs').read_text(encoding='utf8')
assert src.count('https://www.googleapis.com')==1 and src.count('.filter(valid_session)')==1
src=src.replace('https://www.googleapis.com',origin).replace('.filter(valid_session)', '.filter(|v| v.as_str().starts_with(&format!("{ORIGIN}/upload/drive/")))')
Path("test_api.rs").write_text(src,encoding='utf8')
subprocess.run(['pwsh','-NoLogo','-NoProfile','-File','instant_probe.ps1'],check=True)
threading.Thread(target=server.serve_forever,daemon=True).start()
video=root/'instant-source.mp4'
ffmpeg=root/'ffmpeg/bin/ffmpeg.exe'
if not video.is_file():
    subprocess.run([ffmpeg,'-hide_banner','-nostdin','-v','error','-f','lavfi','-i','testsrc2=size=1280x720:rate=30:duration=7','-f','lavfi','-i','sine=frequency=440:duration=7','-vcodec','libx264','-preset','veryfast','-crf','20','-g','30','-acodec','aac','-movflags','frag_keyframe+empty_moov+default_base_moof',video],check=True)
data=video.read_bytes()
assert len(data)>1024*1024
try:
    for mode in ['public','private','recover','manual','expired','refresh','corrupt','cancel','denied','short','exact','disconnect']:
        if mode=='exact': sample=data[:256*1024]
        elif mode=='short': sample=data[:999]
        else: sample=data
        state=dict(mode=mode,permission=0,committed=False,probe=0,lost=False,live=0,sessions=0,refreshed=False,data=bytearray())
        received=threading.Event()
        with tempfile.TemporaryDirectory(dir=root,prefix="streamtest_") as temp:
            f=Path(temp)/'growing.mp4'
            live=mode not in ['short','exact','manual']
            f.write_bytes(sample[:720000] if live else sample)
            p=subprocess.Popen([root/'instant_probe.exe',mode,f],stdin=subprocess.PIPE,env={**os.environ,"NO_PROXY":"127.0.0.1,localhost"})
            try:
                if live:
                    if not received.wait(13): raise RuntimeError('No live upload in '+mode)
                    assert not state['committed'] and state['permission']==0
                    if mode not in ['cancel','disconnect']:
                        with f.open('ab') as out:out.write(sample[720000:])
                p.communicate(b'finish\n',timeout=15)
                assert p.returncode==0,(mode,p.returncode)
            finally:
                if p.poll() is None:
                    p.terminate()
                    p.wait()
            assert state['committed']==(mode not in ['cancel','disconnect'])
            if state['committed']:assert state['data']==sample
            assert state['permission']==int(mode not in ['manual','private','corrupt','cancel','disconnect'])
            if mode=='recover':assert state['probe']>=1
            if mode=='expired':assert state['sessions']==2
            print('PASS',mode,'before stop',state['live'],'bytes; total',len(state['data']),'permission requests',state['permission'],flush=True)
finally:
    server.shutdown();server.server_close()
