"""Probe a single known method against a copied Swan fixture map."""
import json,sqlite3,tempfile,subprocess as sp,sys,shutil
from pathlib import Path
s=Path(sys.argv[1]).resolve()
base=s/'fixtures/tiny-ts'
stamp=(base/'src/store.ts').stat().st_mtime_ns
tests=[('valid',str(stamp),str(base),False),('older','1',str(base),True),
       ('invalid','invalid',str(base),True),('zero','0',str(base),True),
       ('negative','-1',str(base),True),('no-root',str(stamp),'',True),
       ('missing-time',None,str(base),True),('missing-root',str(stamp),None,True)]
with tempfile.TemporaryDirectory() as d:
    for binary in sys.argv[2:]:
        result={}
        for name,t,root,wanted in tests:
            db=Path(d)/(name+'.db')
            shutil.copyfile(s/'rust/tests/data/tiny-ts.swan.db',db)
            with sqlite3.connect(db) as c:
                for key,v in [('scip_time',t),('root',root)]:
                    c.execute('DELETE FROM meta WHERE key=?',(key,))
                    if v is not None: c.execute('INSERT INTO meta(key,value) VALUES(?,?)',(key,v))
            answer=json.loads(sp.check_output([binary,'query',db,'symbol','Store/total']))
            assert answer[0]['relative_path']=='src/store.ts'
            result[name]=bool(answer[0].get('stale'))==wanted
        print(json.dumps(result),flush=True)
    assert all(result.values())
