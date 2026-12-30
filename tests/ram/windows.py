# Peak memory of a Windows server, by case. Temporary: a measure, not a test.
import concurrent.futures as cf, ctypes, http.client, http.server, json, os, socket, ssl, subprocess, sys, tempfile, threading, time
BIN=os.path.abspath(sys.argv[1]); TOKEN='t'*40; PORT=18990
CTX=ssl._create_unverified_context(); tmp=tempfile.mkdtemp(prefix='sar-ram-'); log=open(os.path.join(tmp,'log'),'w')
H={'Authorization':'Bearer '+TOKEN,'Content-Type':'application/json'}
SC={'/ola.py':'print("ola"*200)','/fala.py':'import time\nfor i in range(60): print("linha "*4000,flush=True); time.sleep(.3)','/muito.py':'for i in range(51200): print("x"*1023)','/log.py':'for i in range(3000): print("y"*200)'}
class F(http.server.BaseHTTPRequestHandler):
    def do_GET(s): b=SC[s.path].encode(); s.send_response(200); s.send_header('Content-Length',str(len(b))); s.end_headers(); s.wfile.write(b)
    def log_message(s,*a): pass
fs=http.server.ThreadingHTTPServer(('127.0.0.1',0),F); threading.Thread(target=fs.serve_forever,daemon=True).start(); BASE=f'http://127.0.0.1:{fs.server_address[1]}/'
class C(ctypes.Structure): _fields_=[('cb',ctypes.c_uint32),('faults',ctypes.c_uint32)]+[(f'f{i}',ctypes.c_size_t) for i in range(8)]
k=ctypes.WinDLL('kernel32'); k.OpenProcess.restype=ctypes.c_void_p; k.OpenProcess.argtypes=[ctypes.c_uint32,ctypes.c_int,ctypes.c_uint32]; k.K32GetProcessMemoryInfo.argtypes=[ctypes.c_void_p,ctypes.c_void_p,ctypes.c_uint32]; k.CloseHandle.argtypes=[ctypes.c_void_p]
def cost(pid):
    h=k.OpenProcess(0x1000,0,pid); c=C(); c.cb=ctypes.sizeof(c); k.K32GetProcessMemoryInfo(h,ctypes.byref(c),c.cb); k.CloseHandle(h); return [x/2**20 for x in (c.f0,c.f1,c.f7,c.f6)]
def ask(path,method='GET',body=None):
    c=http.client.HTTPSConnection('127.0.0.1',PORT,timeout=60,context=CTX); c.request(method,path,None if body is None else json.dumps(body),H); r=c.getresponse(); t=r.read(); c.close(); return r.status,t
class Srv:
    def __init__(s,name,slots=4):
        cfg=os.path.join(tmp,'config.json'); json.dump({'listen':f'127.0.0.1:{PORT}','token':TOKEN,'max_slots':slots,'max_starting':0,'resource_profile':'server','allowlist':[BASE],'python':sys.executable,'min_free_disk':'0','min_free_memory':'0','max_job_memory':'128m','history_path':os.path.join(tmp,'jobs.sqlite').replace('\\','/'),'tls_cert':os.environ['CRT'],'tls_key':os.environ['KEY']},open(cfg,'w'))
        s.name=name; s.p=subprocess.Popen([BIN,'serve'],env={**os.environ,'SHUTUP_AND_RUN_CONFIG':cfg},stdout=log,stderr=log,stdin=subprocess.DEVNULL)
        for _ in range(100):
            try:
                if ask('/health')[0]==200: break
            except OSError: time.sleep(.2)
        else: print(open(os.path.join(tmp,'log')).read()[-1500:]); raise SystemExit(1)
        time.sleep(1); s.start=cost(s.p.pid)[1]
    def done(s,note=''):
        time.sleep(2); p,w,cp,cn=cost(s.p.pid); print(f'RAM {s.name:<54} start {s.start:5.1f} PEAK {p:6.1f} after {w:6.1f} | committed peak {cp:6.1f} now {cn:6.1f} MiB  {note}',flush=True); s.p.terminate(); s.p.wait(30); time.sleep(1)
def push(n): return ask('/v1/jobs','POST',{'image':BASE+n,'memory':'64m','timeout_secs':120})
def idle():
    for _ in range(300):
        if not json.loads(ask('/v1/jobs?state=running')[1])['jobs']: return
        time.sleep(.3)
def many(fn,n):
    with cf.ThreadPoolExecutor(n) as e: return list(e.map(lambda _:fn(),range(n)))
def panel():
    for p in ('/health','/v1/jobs?state=running','/v1/jobs?state=ended&limit=50','/metrics','/v1/diagnostics','/v1/repeats'): ask(p)
s=Srv('idle, 10 s'); time.sleep(10); s.done()
s=Srv('everyday: 4 slots, short scripts, a panel, 40 s'); end=time.time()+40; n=[0]
def loop():
    while time.time()<end:
        if push('ola.py')[0] in(200,202): n[0]+=1
        else: time.sleep(.2)
ts=[threading.Thread(target=loop) for _ in range(4)]; [t.start() for t in ts]
while time.time()<end: panel(); time.sleep(1)
[t.join() for t in ts]; idle(); s.done(f'{n[0]} jobs')
s=Srv('16 slots printing, 16 logs open',16); r=many(lambda:push('fala.py'),16); ids=[json.loads(x[1]).get('id') for x in r if x[0] in (200,202)]; end=time.time()+15
while time.time()<end:
    with cf.ThreadPoolExecutor(16) as e: list(e.map(lambda i:ask(f'/v1/jobs/{i}?logs=true'),ids))
    panel(); time.sleep(.5)
idle(); s.done(f'{len(ids)} jobs')
s=Srv('4 scripts printing 50 MiB each at once'); r=many(lambda:push('muito.py'),4); idle(); s.done(str([x[0] for x in r]))
s=Srv('100 people download a whole log (256 KiB)'); i=json.loads(push('log.py')[1])['id']; idle(); time.sleep(1); r=many(lambda:ask(f'/v1/jobs/{i}?logs=all'),100); s.done(f'{len(r[0][1])//1024} KiB, ok {sum(x[0]==200 for x in r)}')
import sqlite3
db=sqlite3.connect(os.path.join(tmp,'jobs.sqlite')); cols=[c[1] for c in db.execute('pragma table_info(jobs)')]; row=db.execute('select * from jobs where ended_at is not null limit 1').fetchone()
for n in range(5000):
    r=list(row); r[cols.index('id')]=f'{n:032x}'; r[cols.index('job_key')]=f'k{n}'; db.execute(f'insert or ignore into jobs({",".join(cols)}) values({",".join("?"*len(cols))})',r)
db.commit(); db.close(); s=Srv('5,000 of history, 10 lists of 2,000 at once'); r=many(lambda:ask('/v1/jobs?state=ended&limit=2000'),10); s.done(f'{r[0][0]} {len(r[0][1])//1024} KiB each')
s=Srv('1000 TLS connections held open'); held=[]
for _ in range(1000):
    try: held.append(CTX.wrap_socket(socket.create_connection(('127.0.0.1',PORT),5)))
    except OSError: break
s.done(f'{len(held)} held')
