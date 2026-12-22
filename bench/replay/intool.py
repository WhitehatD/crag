"""What a note after a tool call would add: the prompt's first three, and up to a budget of notes found
for the calls the agent made next. Usage: python intool.py   (see common.py)"""
from common import answered, called, files, ids, json, prompts, queries

def calltext(tool,subj):
    try: v=json.loads(subj)
    except Exception: v=subj
    if isinstance(v,dict):
        parts=[str(x) for k,x in v.items() if k in ("file_path","path","pattern","query","command","url","description","prompt")] or [str(x) for x in v.values()]
        t=" ".join(parts)
    else: t=str(v or "")
    t=t.replace("\\","/")
    words=[]
    for w in t.split():
        if "/" in w: w=" ".join(w.strip("'\"").split("/")[-2:])
        words.append(w)
    return " ".join(words)[:400]
def turn_calls(o):
    s=o["session"].replace(".jsonl","")
    out=[]
    for tool,subj in [(tool,subj) for at,tool,subj in called.get(s,[]) if at>o["ts"]][:60]:
        if "crag" in tool: break
        if tool in ("TaskCreate","TaskUpdate","TaskList","ScheduleWakeup","TodoWrite"): continue
        t=calltext(tool,subj or "")
        if len(t)>=8: out.append(t)
    return out
BUDGETS=[0,1,2,3,5]
arms=[f"intool budget {b}" for b in BUDGETS]+["intool+prompt ctx budget 3"]
score={a:0 for a in arms}; n=0; deliv={a:0 for a in arms}
for o,gold in prompts():
    calls=turn_calls(o)
    if not calls: continue
    q=o["prompt"]; p=o["project"]
    shown=ids(q,p,answered(o),files(o)+" "+queries(o))[:3]
    tops=[ids(c,p)[:3] for c in calls]
    ctx=[ids(c+"\n"+q[:300],p)[:3] for c in calls]
    n+=1
    for b in BUDGETS:
        got=set(shown); extra=0
        for t in tops:
            if extra>=b: break
            new=[x for x in t if x not in got][:1]
            if new: got|=set(new); extra+=1
        score[f"intool budget {b}"]+=bool(gold&got); deliv[f"intool budget {b}"]+=extra
    got=set(shown); extra=0
    for t in ctx:
        if extra>=3: break
        new=[x for x in t if x not in got][:1]
        if new: got|=set(new); extra+=1
    score["intool+prompt ctx budget 3"]+=bool(gold&got); deliv["intool+prompt ctx budget 3"]+=extra
    if n%20==0: print(n,score,flush=True)
print("prompts with tool calls in the turn",n)
for k in arms: print(f"{k:28s} found {score[k]/n:6.1%}  extra notes/turn {deliv[k]/n:.1f}")
