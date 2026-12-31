#!/usr/bin/env python3
"""Independent Shiki Edition 2026 CLI review. Run from the candidate checkout:
python3 edition_review.py PATH_TO_CLI --previous PATH_TO_09 --development PATH_TO_10 --baseline path/to/specification/edition-2026.json
For a previous Edition 2026 JSON snapshot pass --prior PATH.
For a reproduction, build the historical CLIs in release mode from 38585943cf43010aec79dac16f9e895d7fc496ab and
3f4bfc5b4f1cee95c893bbdb2e9259bc0009bcd1, respectively. No project tests,
runtime internals, assertion libraries or imported checker logic are used.
All subprocesses use a temporary working tree. Node 24 and a Rust toolchain
with wasm32-wasip1 are needed. An omitted baseline disables that explicit
comparison and is recorded in the result. JSON goes to standard output.
"""
import argparse, hashlib, json, os, platform, re, shutil, subprocess, sys, tempfile
from pathlib import Path
from copy import deepcopy

def require(test, context):
    if not test:
        raise ValueError(str(context)[:1600])

def digest(data):
    return hashlib.sha256(data).hexdigest()

def evaluate(name, fn, *args):
    try:
        fn(*args)
    except Exception as exc:
        problem = f'{type(exc).__name__} {exc}'
        print(name, problem, file=sys.stderr)
        failed[name] = problem
    else:
        passed.append(name)

def run(*args, cli=None, status=0, data=None, cwd=None):
    command = [str(cli or candidate), *map(str,args)]
    p = subprocess.run(command, input=data, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                       cwd=cwd, timeout=180)
    require(p.returncode == status, (command, p.returncode, p.stdout[:400],p.stderr[:800]))
    return p

def source(path, code):
    Path(path).write_bytes(code.encode())

def span_check(diag, path=None, token=None, code=None):
    require(type(diag['schemaVersion']) == int and diag['schemaVersion'] == 1 and
            diag['severity'] == 'error' and isinstance(diag['message'],str) and
            re.fullmatch(r'SHK-[A-Z][0-9]{3}',diag['code']) and diag['suggestedFixes']==[],diag)
    s = diag['span']
    a,b = s['startByte'],s['endByte']
    require(isinstance(s['file'],str) and type(a)==int and type(b)==int and 0<=a<=b,diag)
    if code:
        require(diag['code']==code,(code,diag))
    if path:
        raw = Path(path).read_bytes()
        require(Path(s['file']).resolve()==Path(path).resolve() and b<=len(raw),diag)
        raw[:a].decode()
        actual = raw[a:b].decode()
        if token:
            require(actual==token,(token,actual,diag))
    return a,b

def reject(text, code=None, token=None, command='check', target=None, partial=''):
    path = 'negative.shiki'
    source(path,text)
    args = ['--target',target] if target else []
    p = run(command,path,'--format','json',*args,status=1)
    require(p.stdout==partial.encode(),p.stdout)
    span_check(json.loads(p.stderr),path,token,code)

def portable(text, want, target):
    path = 'portable.shiki'
    source(path,text)
    p = run('run',path,'--target',target,'--format','json')
    require(p.stdout==want.encode() and not p.stderr,(p.stdout,want,p.stderr))

def fmt_and_check(text, want):
    path = Path('formatted.shiki')
    source(path,text)
    first = run('fmt','--stdout',path).stdout
    require(not first.startswith(b'\xef\xbb\xbf') and b'\r' not in first, first)
    run('fmt',path)
    require(first==path.read_bytes(), 'stdout/write mismatch')
    run('fmt','--check',path)
    require(first==run('fmt','--stdout',path).stdout,'second formatting pass differs')
    require(run('run',path).stdout==want.encode(),'formatting changed output')

def main(body):
    return 'fn main() effects { Console } {\n'+body+'\n}\n'

def portable_case(name, text, output):
    for target in ('interpreter','native','wasm'):
        evaluate(name+'/'+target, portable,text,output,target)
    evaluate(name+'/format',fmt_and_check,text,output)

def lexical():
    # NFC applies to identifiers only. The BOM and both kinds of CR are deliberate.
    text = '\ufefffn main() effects { Console } {\r\n let e\u0301 = 21 // one\r let n = é /* a\n/* inner */ */ *\n 2\r'
    text += r'''
    let mark = "e\u{301}"
    assert mark != "é"
    assert mark.len() == 2
    let s = "雪𝄞e\u{301}"
    println(s.len())
    println(s.byte_len())
    println(s.get(1).unwrap_or('?'))
    assert s.get(-1).is_none()
    assert s.get(s.len()).is_none()
    println(s.split("").join("."))
    println("aaaaa".split("aa").join("-"))
    println("　+042\t".trim().to_int().unwrap_or(0))
    assert "４２".to_int().is_none() && "1_0".to_int().is_none()
    assert " 7".to_int().is_none() && "+".to_int().is_none()
    println(n)
    println(0b11 + 0o7 + 0x1_0 + 4_0)
    println(3 + 2 * 5 << 1)
    println(9 - 6 - 2)
}
'''
    s = '雪𝄞e\u0301'
    return text, f'{len(s)}\n{len(s.encode())}\n{s[1]}\n.{".".join(s)}.\n--a\n42\n42\n66\n26\n1\n'

order = '''
fn mark(x: Int) -> Int effects { Console } { print(x); x }
fn pair(a: Int, b: Int) -> Int { 10 * a + b }
fn safe(v: Option[Int]) -> Option[Int]
ensures result.is_none() || result.unwrap_or(0) > 0
{ Some(v? + 1) }
fn main() effects { Console } {
  println(pair(mark(1), mark(2)) + mark(3))
  println(Some(mark(4)).unwrap_or(mark(5)))
  assert false && (mark(6) == 6) || true
  assert true || (mark(7) == 7)
  println(if true { mark(8) } else { mark(9) })
  assert safe(None).is_none()
  assert safe(Some(4)).unwrap_or(0) == 5
  println(match Some(3) { Some(n) if n == 2 => 0, Some(n) => n, None => 0 })
  println(4 |> pair(2))
}
'''

collections = '''
fn sum(a: Int, b: Int) -> Result[Int,String] {
  if b == 2 { return Err("stop") }
  assert b < 2
  Ok(a + b)
}
fn main() effects { Console } {
  let mut xs = [9, 2, 1]
  let before = xs
  xs[0] = 0
  assert before[0] == 9
  assert xs.get(-1).is_none() && xs.get(3).is_none()
  assert xs.slice(0,4).is_none() && xs.slice(2,1).is_none()
  assert xs.zip(["x"]).len() == 1
  assert xs.zip(["x"])[0].1 == "x"
  let m: Map[String, Int] = Map.new()
  let m2 = m.insert("は",3).insert("b",1).insert("a",2)
  assert m.is_empty() && m2.len() == 3
  println(m2.keys().collect().join("/"))
  let s: Set[Int] = Set.new()
  let t = s.insert(2).insert(-1).insert(2)
  assert s.is_empty() && t.len() == 2
  let pipe = (0..=7).filter(fn(i: Int) { i % 2 == 0 }).skip(1).take(2).enumerate()
  for (index, x) in pipe { print(index); print(x) }
  for (index, x) in pipe { print(index); print(x) }
  println("")
  assert (0..<7).filter(fn(i: Int) { i > 1 }).position(fn(i: Int) { i == 4 }).unwrap_or(-1) == 2
  assert (9..=4).count() == 0
  assert (9..<4).all(fn(i: Int) { false })
  assert (0..<8).try_fold(0,sum).is_err()
  assert (0..<4).map(fn(i: Int) { 1 / (1 - i) }).take(1).count() == 1
  assert (Int.MAX..=Int.MAX).count() == 1
  assert (Int.MAX..<Int.MAX).count() == 0
  println(t.iter().fold(0,fn(a: Int,b: Int) { a * 10 + b }))
}
'''

generic = '''
trait Read { fn read(self: Self) -> Int }
trait Valid { fn valid(self: Self) -> Bool }
struct A { n: Int }
impl Read for A { fn read(self: Self) -> Int { self.n } }
impl Valid for A { fn valid(self: Self) -> Bool { self.n > 0 } }
struct Holder[T] { t: T }
impl[X: Read + Valid] Holder[X] {
  fn score(self: Self) -> Int { if self.t.valid() { self.t.read() } else { 0 } }
}
fn evaluate[X: Read + Valid](x: X) -> Int { Holder { t: x }.score() }
fn through[T: Valid + Read](x: T) -> Int { evaluate[T](x) }
struct Ticket[T] { n: Int; data: T; invariant n > 0 }
fn id[T](x: T) -> T { x }
fn next(i: Int) -> Array[Int] { [i + 1] }
fn main() effects { Console } {
  println(A { n: 9 } |> through[A]())
  assert Ticket.try_from[String](0,"x").is_err()
  assert Ticket.try_from(7,true).is_ok()
  assert id[Int](8) == 8 && id[Bool](true)
  let id = [fn(a: Int) { a + 3 }]
  let Int = 0
  println(id[Int](4))
  println(6 |> next[0])
}
'''

affine = '''
affine struct Handle { id: Int }
affine struct Envelope[T] { slot: Option[T] }
affine enum Slot[T] { Full(T), Vacant }
fn close(x: Slot[Envelope[Handle]]) -> Int {
  match x {
    Slot.Full(env) => match env.slot { Some(h) => h.id, None => 0 },
    Slot.Vacant => 0,
  }
}
fn main() effects { Console } {
  let h = Handle { id: 34 }
  let x = Slot.Full(Envelope { slot: Some(h) })
  println(close(x))
  println(close(Slot.Vacant))
}
'''

def numeric():
    lines,output = [],[]
    for bits in (8,16,32,64,128):
        for signed in (True,False):
            ty = ('I' if signed else 'U')+str(bits)
            tag = ty.lower()
            lo = -(1<<(bits-1)) if signed else 0
            hi = (1<<(bits - int(signed))) - 1
            lines += [
                f'assert {ty}.MIN == {lo}{tag} && {ty}.MAX == {hi}{tag}',
                f'assert {ty}.MAX.checked_add(1{tag}).is_none()',
                f'assert {ty}.MIN.checked_sub(1{tag}).is_none()',
                f'assert {ty}.MAX.checked_mul(2{tag}).is_none()',
                f'assert {ty}.MIN.checked_div(0{tag}).is_none()',
                f'assert {ty}.MIN.checked_rem(0{tag}).is_none()',
                f'assert {ty}.MAX.saturating_add(1{tag}) == {ty}.MAX',
                f'assert {ty}.MAX.wrapping_add(1{tag}) == {ty}.MIN',
                f'println({ty}.MAX << 1{tag})',
                f'println({ty}.MIN >> {bits-1}{tag})',
            ]
            output += [-2 if signed else hi-1,-1 if signed else 0]
            if signed:
                lines += [f'assert {ty}.MIN.checked_div(-1{tag}).is_none()',
                          f'assert {ty}.MIN.checked_rem(-1{tag}).is_none()',
                          f'println(-13{tag} / 5{tag})',f'println(-13{tag} % 5{tag})']
                output += [-2,-3]
            if ty != 'I64':
                lines += [f'assert "{hi}".to_{tag}().unwrap_or(0{tag}) == {ty}.MAX',
                          f'assert "{hi+1}".to_{tag}().is_none()']
    lines += [r'''
    let m: Map[U128,String] = Map.new()
    let keyed = m.insert(U128.MAX,"large").insert(1u128,"one").insert(0u128,"zero")
    assert keyed.values().collect().join(",") == "zero,one,large"
    assert 0xffu8 == 255u8 && -0x80i8 == -128i8
    assert 0o377u8 == 0b1111_1111u8
    assert (match -128i8 { -128i8 => true, _ => false })
    assert 65504.0f16.is_finite() && !65520.0.to_f16().is_finite()
    assert 1.00048828125f16 == 1.0f16
    assert 1.0004882812500002f16.to_f64() == 1.0009765625
    assert 1.00390625bf16 == 1.0bf16
    assert 1.0039062500000002bf16.to_f64() == 1.0078125
    assert 16777217.0f32 == 16777216.0f32
    assert (0.0f16/0.0f16) != (0.0f16/0.0f16)
    assert -0.0bf16 == 0.0bf16
    assert (1.0f16 / 3.0f16).to_f64() == 0.333251953125
    ''']
    return main('\n'.join(lines)), ''.join(str(x)+'\n' for x in output)

def check_diagnostics():
    path = Path('diagnostics.shiki')
    code = '\ufefffn main() { let 文字 = "😀"; let a: Int = false; let b: Bool = 42; 名前 }\r\nfn z() { 帰る }\r'
    source(path,code)
    tokens = [('SHK-T001','false'),('SHK-T001','42'),('SHK-N001','名前'),('SHK-N001','帰る')]
    for all_errors in (False,True):
        p = run('check',path,'--format','json',*(['--all'] if all_errors else []),status=1)
        items = [json.loads(line) for line in p.stderr.splitlines()]
        require(len(items)==(4 if all_errors else 1) and not p.stdout,items)
        for item,(kind,token) in zip(items,tokens):
            a,b = span_check(item,path,token,kind)
            require(a==code.encode().index(token.encode()),item)
    source(path,'fn main() {}')
    p = run('check',path,'--format','json','--all')
    ok = {'schemaVersion':1,'command':'check','status':'ok','diagnostics':[]}
    require(not p.stderr and json.loads(p.stdout)==ok, (p.stdout,p.stderr))
    run('unrecognized-subcommand',status=2)
    run('check',path,'--unknown',status=2)
    run('check',path,'--locked',status=2)
    run('check',path,'--offline',status=2)

def parse_recovery():
    bad = Path('recovery.shiki')
    code = '\ufefffn main() effects { Console } { println("should not execute"); let x = 😕; let y = ; }\r\nfn another() { let b = ; }\r'
    source(bad,code)
    p = run('check',bad,'--all','--format','json',status=1)
    ds = [json.loads(line) for line in p.stderr.splitlines()]
    require(len(ds)==3 and not p.stdout,ds)
    offsets = [span_check(d,bad,t,c)[0] for d,c,t in zip(ds,['SHK-L001','SHK-P001','SHK-P001'],['😕',';',';'])]
    require(offsets==sorted(set(offsets)),offsets)
    p = run('run',bad,'--format','json',status=1)
    require(not p.stdout,p.stdout)
    span_check(json.loads(p.stderr),bad,'😕','SHK-L001')
    run('fmt',bad,status=1)
    require(bad.read_bytes()==code.encode(),'invalid file modified')
    source('dependent.shiki','import child\r\nfn main() { child.f() }\r')
    source('child.shiki','module child\r\npub fn f() { let a = 😱; let b = ; }\r')
    p = run('check','dependent.shiki','--all','--format','json',status=1)
    ds = [json.loads(line) for line in p.stderr.splitlines()]
    require(len(ds)==2,ds)
    span_check(ds[0],'child.shiki','😱','SHK-L001')
    span_check(ds[1],'child.shiki',';','SHK-P001')

def lsp():
    path = Path('editor.shiki').resolve()
    uri = path.as_uri()
    text = 'fn main() { let 名 = "😀"; let n: Int = false; 未定義 }\r\n'
    def location(token):
        before = text[:text.index(token)]
        offset = len(before.encode('utf-16le'))//2
        return {'start': {'line':0,'character':offset},
                'end': {'line':0,'character':offset+len(token.encode('utf-16le'))//2}}
    msgs = [
        dict(id=1,method='initialize',params={'capabilities':{}}),
        dict(method='initialized',params={}),
        dict(method='textDocument/didOpen',params={'textDocument':dict(uri=uri,version=1,languageId='shiki',text=text)}),
        dict(method='textDocument/didChange',params={'textDocument':dict(uri=uri,version=2),'contentChanges':[
            {'range':location('未定義'),'text':'()'},{'range':location('false'),'text':'1'}]}),
        dict(id=2,method='shutdown',params=None),
        dict(method='exit',params=None),
    ]
    frames = []
    for msg in msgs:
        raw = json.dumps({'jsonrpc':'2.0',**msg},ensure_ascii=False).encode()
        frames.append(f'Content-Length: {len(raw)}\r\n\r\n'.encode()+raw)
    raw = run('lsp',data=b''.join(frames)).stdout
    updates = []
    while raw:
        headers,raw = raw.split(b'\r\n\r\n',1)
        length = int(re.search(br'Content-Length: *(\d+)',headers,re.I)[1])
        msg,raw = json.loads(raw[:length]),raw[length:]
        require('error' not in msg,msg)
        if msg.get('method')=='textDocument/publishDiagnostics' and msg['params']['uri']==uri:
            updates.append(msg['params']['diagnostics'])
    require(len(updates)>=2 and not updates[-1],updates)
    require([d['range'] for d in updates[0]]==[location('false'),location('未定義')],updates)

def structural(baseline,now):
    if baseline['abiVersion']==3 and now['abiVersion']==4:
        source('old-abi.json',json.dumps(baseline))
        run('compat','--against','old-abi.json','--format','json',status=1)
        baseline = {**baseline,'abiVersion':4}  # compare the language surface separately
    for key in baseline:
        if key=='methods':
            for name,sig in baseline[key].items():
                require(now[key].get(name)==sig,(key,name,sig,now[key].get(name)))
        elif key=='effects':
            require(set(baseline[key])<=set(now[key]),key)
        elif key=='operators':
            # Only ** at precedence 14 may be absent in earlier snapshots.
            require(now[key]=={'**':14, **baseline[key]},key)
        else:
            require(now[key]==baseline[key],key)
    source('baseline.json',json.dumps(baseline))
    p = run('compat','--against','baseline.json','--format','json')
    report = json.loads(p.stdout)
    require(report['compatible'] is True and report['methodsChecked']==len(baseline['methods']),report)

def mutant(now,field):
    baseline = deepcopy(now)
    if field=='methods':
        baseline[field]['Int.checked_add'] = 'fn(Int) -> Int'
    elif field=='operators':
        baseline[field]['+'] += 1
    elif field=='edition':
        baseline[field] = '2025'
    elif field=='effects':
        baseline[field].append('RequiredPriorEffect')
    elif isinstance(baseline[field],list):
        baseline[field].pop()
    else:
        baseline[field] += 1
    source('incompatible.json',json.dumps(baseline))
    p = run('compat','--against','incompatible.json','--format','json',status=1)
    span_check(json.loads(p.stderr),'incompatible.json')

def project_migration(cli,version):
    base = Path('migration-'+version)
    base.mkdir()
    for name in ('sample','math','helper'):
        run('new',name,*(['--lib'] if name!='sample' else []),cli=cli,cwd=base)
    run('publish','math','--registry','store',cli=cli,cwd=base)
    project = base/'sample'
    manifest = project/'shiki.toml'
    source(manifest, manifest.read_text()+'math = "0.1"\nhelper = { path = "../helper" }\n')
    program = project/'src/main.shiki'
    source(program,'import math\nimport helper\nfn main() effects { Console } { println(helper.double(math.double(3))) }\n@test fn pinned() { assert math.double(3) == 6 }\n')
    run('lock','sample','--registry','store',cli=cli,cwd=base)
    lock = project/'shiki.lock'
    original = lock.read_bytes()
    record = json.loads(original)
    require(record['schemaVersion']==1 and record['abiVersion']==3,record)
    require(len(record['packages'])==3,record)
    require(run('run','sample','--locked','--offline',cwd=base,cli=cli).stdout==b'12\n',version)
    run('check','sample','--locked','--offline',cwd=base,status=1)
    require(lock.read_bytes()==original,'rejected lock was rewritten')
    lock.rename(project/'abi3.lock')
    run('lock','sample','--registry','store',cwd=base)
    original = lock.read_bytes()
    require(json.loads(original)['abiVersion']==4,'new lock ABI')
    # Make a newer version visible after pinning. It has a different observable result.
    dep = base/'math/shiki.toml'
    source(dep,dep.read_text().replace('0.1.0','0.1.1'))
    source(base/'math/src/lib.shiki','pub fn double(x: Int) -> Int { x * 3 }\n')
    run('publish','math','--registry','store',cli=cli,cwd=base)
    require(run('run','sample','--locked','--registry','store',cwd=base).stdout==b'12\n',version)
    shutil.rmtree(base/'store')
    run('check','sample','--locked','--offline',cwd=base)
    run('test','sample','--offline',cwd=base)
    require(run('run','sample','--locked','--offline',cwd=base).stdout==b'12\n',version)
    source(program,program.read_text().replace('double(3)))','double(4)))'))
    require(run('run','sample','--locked','--offline',cwd=base).stdout==b'16\n',version)
    for path,change in ((manifest,b'\n# changed\n'),(base/'helper/src/lib.shiki',b'\n// changed\n')):
        before = path.read_bytes()
        path.write_bytes(before+change)
        p = run('check','sample','--locked','--offline','--format','json',cwd=base,status=1)
        span_check(json.loads(p.stderr))
        path.write_bytes(before)
    require(lock.read_bytes()==original,'unexpected relock')
    run('check','sample','--locked','--offline',cwd=base)

def artifact(cli, version, backend, old):
    base = Path('artifact-'+version+'-'+backend)
    base.mkdir()
    source(base/'a.shiki','fn main() effects { Console } { println("Δ"); println(2 * 21) }\n')
    name = 'a.wasm' if backend=='wasm' else 'a'
    p = run('build','a.shiki','--target',backend,'--format','json','-o',name,cli=cli,cwd=base)
    metadata = json.loads(p.stdout)
    require(metadata['abiVersion']==(3 if old else 4) and metadata['schemaVersion']==1 and metadata['compilerVersion']==version and
            metadata['backend']==backend and metadata['features']==[] and metadata['target']==abi['targets'][backend] and
            metadata['sha256']==digest((base/name).read_bytes()),metadata)
    record = base/'record.json'
    record.write_bytes(p.stdout)
    run('abi',name,'--metadata','record.json',cwd=base,cli=cli)
    run('abi',name,'--metadata','record.json',cwd=base,status=1 if old else 0)
    run('abi',name,'--metadata','record.json','--compatible',cwd=base,status=1 if old else 0)
    if backend=='wasm':
        js = """
        const fs = require('node:fs');
        const { WASI } = require('node:wasi');
        const wasi = new WASI({version:'preview1', returnOnExit:true});
        const mod = new WebAssembly.Module(fs.readFileSync('a.wasm'));
        const inst = new WebAssembly.Instance(mod, wasi.getImportObject());
        if(inst.exports.shiki_abi_version() !== Number(process.argv[1])) throw new Error('ABI');
        if(wasi.start(inst)!==0) throw new Error('WASI exit code');
        """
        result = run('--no-warnings','-e',js,str(metadata['abiVersion']),cli='node',cwd=base)
    else:
        result = run(cli=str((base/name).resolve()),cwd=base)
    require(result.stdout=='Δ\n42\n'.encode() and not result.stderr,(result.stdout,result.stderr))
    for key,value in [('schemaVersion',2),('abiVersion',2),('compilerVersion','1.0.0-rc.9'),
                      ('features',['x']),('sha256','0'*64),('target','invalid'),('backend','mir')]:
        source(record,json.dumps({**metadata,key:value}))
        run('abi',name,'--metadata','record.json','--compatible',cwd=base,status=1)
    if not old and re.fullmatch(r'1\.\d+\.0-dev',version):
        minor = int(version.split('.')[1])
        # Synthetic metadata tests the acceptance rule, not artifact provenance.
        for release, status in [('1.0.0-rc.1',0),('1.17.0-dev',0),('1.17.0',0),
                                ('1.18.0',int(version == '1.18.0-dev')),('1.19.0-dev',1),
                                ('1.32.0',int(minor <= 32)),('1.33.0-dev',1),
                                *[(f'1.{v}.0-dev',0) for v in (21,32,36,40) if v < minor],
                                (f'1.{minor}.0',1),(f'1.{minor+1}.0-dev',1),
                                ('0.9.0',1),('2.0.0',1)]:
            source(record,json.dumps({**metadata,'compilerVersion':release}))
            run('abi',name,'--metadata','record.json',cwd=base,status=1)
            run('abi',name,'--metadata','record.json','--compatible',cwd=base,status=status)
    record.write_bytes(p.stdout)
    with (base/name).open('ab') as f:
        f.write(b'changed')
    run('abi',name,'--metadata','record.json','--compatible',cwd=base,status=1)

def modules():
    source('dep.shiki', """module dep
pub fn MAX() -> Int { 37 }
pub struct Shared { hidden: Int, pub visible: Int }
pub fn make() -> Shared { Shared { hidden: 2, visible: 3 } }
""")
    portable('import dep as I8\n'+main('println(I8.MAX()); println(I8.make().visible)'), '37\n3\n','interpreter')
    reject('import dep\n'+main('println(dep.make().hidden)'),'SHK-N004','hidden')
    reject('import dep\n'+main('let x = dep.Shared { hidden: 1, visible: 5 }; println(x.visible)'),'SHK-N004','hidden')
    source('a.shiki','module a\nimport b\npub fn x() -> Int { b.y() }\n')
    source('b.shiki','module b\nimport a\npub fn y() -> Int { a.x() }\n')
    source('cycle.shiki','import a\nfn main() { let x = a.x() }')
    p = run('check','cycle.shiki','--format','json',status=1)
    span_check(json.loads(p.stderr),'b.shiki','a','SHK-I003')

def reserved(words):
    for keyword in words:
        reject('fn main() { let '+keyword+' = 1 }')
    portable(main('let affine = 7; println(affine)'),'7\n','interpreter')

def cases():
    portable_case('lexical',*lexical())
    portable_case('order',order,'12315\n454\n88\n3\n42\n')
    portable_case('collections',collections,'a/b/は\n02140214\n-8\n')
    portable_case('generic',generic,'9\n7\n7\n')
    portable_case('affine',affine,'34\n0\n')
    portable_case('numeric',*numeric())
    shadows = '''
    enum U16 { MAX, MIN }
    newtype U8 = Int
    struct Limits { MIN: Int }
    fn ident[I32](x: I32) -> I32 { x }
    fn main() effects { Console } {
      let x: U16 = U16.MAX
      println(match x { U16.MAX => 2, U16.MIN => 3 })
      let y: U8 = U8(11)
      println(y.value())
      assert ident[Bool](true)
      let I8 = Limits { MIN: 17 }
      println(I8.MIN)
    }
    '''
    portable_case('shadowing',shadows,'2\n11\n17\n')
    evaluate('modules/visibility-alias-cycle',modules)
    evaluate('diagnostics/exit-and-token',check_diagnostics)
    evaluate('diagnostics/parse-import-refuse',parse_recovery)
    evaluate('diagnostics/lsp-utf16-edits',lsp)
    for name,text,code,token in [
        ('no-console','fn main() { println(1) }','E001','println'),
        ('immutable','fn main() { let i = 1; i = 2 }','T004','i'),
        ('no-implicit-promotion','fn main() { let x: F64 = 1 }','T001','1'),
        ('mixed-compare',main('println(true == 1 < 2)'),'P001','<'),
        ('chain-range',main('println(0..<1..=2)'),'P001','..='),
        ('guard-incomplete',main('let x = match true { true if true => 1, false => 2 }'),'M001',None),
        ('negative-pattern',main('let x = match 0i8 { -129i8 => 1, _ => 2 }'),'L002',None),
        ('explicit-type','fn f[T](x:T)->T{x} fn main(){let a=f[Int](true)}','T001','true'),
        ('explicit-arity','fn f[T](x:T)->T{x} fn main(){let a=f[Int,Bool](1)}','T002',None),
        ('duplicate-bound','trait A{} fn f[T:A+A](x:T) {} fn main(){}','T007',None),
        ('missing-bound','trait A{} trait B{} fn f[T:A+B](x:T){} fn g[T:A](x:T){f[T](x)} fn main(){}','T007',None),
        ('ambiguous','trait A {fn v(self: Self)->Int} trait B {fn v(self: Self)->Int} fn f[T:A+B](x:T)->Int{x.v()} fn main(){}','T007',None),
        ('marker','trait A{} trait B{} struct X { n: Int } impl A for X {} struct P[T]{v:T} impl[T:A+B] A for P[T]{} fn f[T:A](x:T){} fn main(){f(P{v:X { n: 1 }})}','T007',None),
        ('impl-arity','struct S[T]{t:T} impl[X,Y] S[X]{fn get(self:Self)->X{self.t}} fn main(){}','T007',None),
        ('invariant-literal','struct P[T]{v:T; n:Int; invariant n>0} fn main(){ let x=P{v:3,n:0} }','T012',None),
        ('affine-explicit','affine struct Handle { id:Int } fn f[T](x:T) {} fn main() { f[Handle](Handle{id:1}) }','T013',None),
        ('affine-vacant','affine enum Slot { Idle, Active(Int) } fn main() { let x=Slot.Idle; let w=x; let z=x }','T013','x'),
        ('affine-transitive','affine struct A {x:Int} affine enum E[T]{NeverA,HasList(Array[T])} affine struct P[T]{inner:E[T]} fn main(){let x: P[A]=P{inner:E.NeverA}}','T013',None),
        ('index-width',main('println([1u8, 2u8][1u8])'),'T001','1u8'),
        ('range-width',main('println(1u8..=2u8)'),'T001',None),
        ('width-mix',main('println(1u8 + 2u16)'),'T001',None),
        ('float-key',main('let xs: Set[F16] = Set.new()'),'T008',None),
    ]:
        evaluate('reject/'+name,reject,text,'SHK-'+code,token)

    for literal in ('1__0','0x_ff','1_0_','2_.0','1e_1','1.0e+_1','1f16','1e309','3.5e38f32','65520.0f16','128i8','-129i8','256u8','-1u64','2147483648i32','-9223372036854775809i64',str(2**128)+'u128'):
        evaluate('literal/'+literal,reject,main('println('+literal+')'),'SHK-L002')
    for expression,code in [
        ('Int.MAX + 1','R001'),('Int.MIN / -1','R001'),('Int.MIN % -1','R001'),
        ('-Int.MIN','R001'),('1 << 64','R001'),('1 >> -1','R001'),
        ('1 / 0','R002'),('1 % 0','R002'),('[1][-1]','R007'),('[2][1]','R007'),
        ('[1].iter().skip(-1)','R007'),('Some(5).unwrap_or(1 / 0)','R002'),
        ('-128i8 / -1i8','R001'),('I128.MIN % -1i128','R001'),('U128.MAX + 1u128','R001'),
        ('1u8 - 2u8','R001'),('3u8 << 8u8','R001'),('3u8 / 0u8','R002'),
    ]:
        evaluate('trap/'+expression,reject,main('println('+expression+')'),'SHK-'+code,None,'run')
    for name,text,code in [
        ('assert',main('assert false'),'R003'),
        ('ensures-option','fn f(x: Option[Int]) -> Option[Int] ensures result.is_some()\n{ Some(x?) } fn main() { let a = f(None) }','R004'),
        ('ensures-result','fn f(x: Result[Int,String]) -> Result[Int,String] ensures result.is_ok()\n{ Ok(x?) } fn main() { let a = f(Err("error")) }','R004'),
        ('requires-before-body','fn f(x: Int) -> Int requires x > 0\n{ 1 / x } fn main() { let n = f(0) }','R004'),
        ('continue-invariant',main('let mut i = 0; while i < 2\ninvariant i == 0\n{ i += 1; continue }'),'R004'),
        ('continue-decreases',main('let mut i = 0; while i < 2\ndecreases 2\n{ i += 1; continue }'),'R004'),
    ]:
        evaluate('trap/'+name,reject,text,'SHK-'+code,None,'run')
    for target in ('interpreter','native','wasm'):
        text = '\ufefffn main() effects { Console } { println("前"); let x = Int.MIN % -1 }\r\n'
        evaluate('partial/'+target,reject,text,'SHK-R001','Int.MIN % -1','run',target,'前\n')

def suite():
    global abi
    version = run('--version').stdout.decode().split()[-1]
    abi = json.loads(run('abi').stdout)
    require(abi['abiVersion']==4 and abi['schemaVersion']==1 and abi['compilerVersion']==version and
            abi['targets']['wasm']=='wasm32-wasip1' and set(abi['wasmExports'])=={'_start','shiki_abi_version'},abi)
    now = json.loads(run('compat').stdout)
    require(now['edition']=='2026' and now['abiVersion']==4 and now['lockSchema']==now['diagnosticSchema']==now['schemaVersion']==1,now)
    details.update(version=version,abi=abi,methods=len(now['methods']),candidateSHA256=digest(candidate.read_bytes()))
    if args.baseline:
        recorded = json.loads(args.baseline.read_bytes())
        details.update(baselineSHA256=digest(args.baseline.read_bytes()),baselineMethods=len(recorded['methods']))
        evaluate('structural/recorded',structural,recorded,now)
    if args.prior:
        prior = json.loads(args.prior.read_bytes())
        details.update(priorSHA256=digest(args.prior.read_bytes()),priorMethods=len(prior['methods']))
        evaluate('structural/prior',structural,prior,now)
    evaluate('structural/current',structural,now,now)
    details.update(reserved=len(now['reserved']))
    evaluate('structural/reserved-words',reserved,now['reserved'])
    for field in sorted(now):
        evaluate('structural/mutate-'+field,mutant,now,field)
    for cli,expected in [(args.previous,'0.9.0-dev'),(args.development,'1.0.0-dev'),(candidate,version)]:
        if not cli:
            continue
        require(run('--version',cli=cli).stdout.decode().split()[-1]==expected,expected)
        details.setdefault('binarySHA256',{})[expected]=digest(cli.read_bytes())
        if expected=='1.0.0-dev':
            earlier = json.loads(run('compat',cli=cli).stdout)
            details['developmentMethods']=len(earlier['methods'])
            evaluate('structural/development',structural,earlier,now)
        if cli!=candidate:
            evaluate('migration/'+expected,project_migration,cli,expected)
        for backend in ('native','wasm'):
            evaluate('artifact/'+expected+'/'+backend,artifact,cli,expected,backend,cli!=candidate)
    cases()

if __name__=='__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('cli',type=Path)
    parser.add_argument('--previous',type=Path)
    parser.add_argument('--development',type=Path)
    parser.add_argument('--baseline',type=Path)
    parser.add_argument('--prior',type=Path)
    args = parser.parse_args()
    candidate = args.cli.resolve(strict=True)
    for key in ('previous','development','baseline','prior'):
        if getattr(args,key):
            setattr(args,key,getattr(args,key).resolve(strict=True))
    details = dict(python=platform.python_version(),system=platform.system(),machine=platform.machine(),
                   driverSHA256=digest(Path(__file__).read_bytes()),previous=bool(args.previous),
                   development=bool(args.development),baseline=bool(args.baseline),prior=bool(args.prior))
    passed,failed = [],{}
    with tempfile.TemporaryDirectory(prefix='edition-replay-') as temp:
        os.chdir(temp)
        for tool in ('rustc','node'):
            details[tool]=run('--version',cli=tool).stdout.decode().strip()
        suite()
        require(details['candidateSHA256']==digest(candidate.read_bytes()),'CLI changed during review')
    print(json.dumps(dict(environment=details,passed=len(passed),failed=len(failed),cases=passed,failures=failed),
                     indent=2,sort_keys=True,ensure_ascii=False))
    sys.exit(bool(failed))
