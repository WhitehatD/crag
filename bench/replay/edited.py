import json,sqlite3,bisect
from datetime import datetime
c=sqlite3.connect('ledger0.db')
def t(s):
    try: return datetime.fromisoformat(s.replace('Z','+00:00')).timestamp()
    except Exception: return None
saves=[(t(a),s) for s,a in c.execute("select session_id,at from tool_calls where tool like '%crag__save'") if t(a)]
saves.sort(); st=[x[0] for x in saves]
notes={i:t(a) for i,a in c.execute("select id,created_at from insights where origin='ledger'") if a and t(a)}
note_sess={}
for i,ts in notes.items():
    k=bisect.bisect_left(st,ts-30)
    best=None
    while k<len(saves) and saves[k][0]<=ts+30:
        if best is None or abs(saves[k][0]-ts)<abs(best[0]-ts): best=saves[k]
        k+=1
    if best: note_sess[i]=best[1]
norm=lambda p:p.replace(chr(92),'/').lower()
edits={}
for s,p,tool,at in c.execute("select session_id,path,tool,touched_at from working_set where tool in ('Edit','Write','MultiEdit','apply_patch','NotebookEdit')"):
    edits.setdefault(s,[]).append((t(at),norm(p)))
note_files={}
for i,s in note_sess.items():
    fs={p for a,p in edits.get(s,[]) if a and a<=notes[i] and a>=notes[i]-6*3600}
    if fs: note_files[i]=fs
print('notes linked to a session',len(note_sess),'with edited files',len(note_files))
d=json.load(open('dataset.json',encoding='utf-8'))
by_file={}
for i,fs in note_files.items():
    for f in fs: by_file.setdefault(f,[]).append(i)
n=hit=deliv=0; base=json.load(open('hook_rows.json'))
hb={r['ts']:r for r in base}
for o in d:
    s=o['session'].replace('.jsonl','')
    touched=[norm(p) for (p,) in c.execute("select path from working_set where session_id=? and touched_at>? order by id limit 60",(s,o['ts']))]
    if not touched: continue
    n+=1; got=set(hb.get(o['ts'],{}).get('hook',[])); extra=0
    for f in touched:
        if extra>=3: break
        cands=[x for x in by_file.get(f,[]) if notes[x]<t(o['ts']) and x not in got]
        if cands:
            got.add(max(cands,key=lambda x:notes[x])); extra+=1
    deliv+=extra
    gold=set(o['gold']); hit+=bool(gold&got)
base_hit=sum(bool(set(o['gold'])&set(hb.get(o['ts'],{}).get('hook',[]))) for o in d if c.execute("select 1 from working_set where session_id=? and touched_at>? limit 1",(o['session'].replace('.jsonl',''),o['ts'])).fetchone())
print('prompts with touches',n,'prompt-only',base_hit,'with edited-file delivery',hit,'extra notes/turn %.2f'%(deliv/max(n,1)))
