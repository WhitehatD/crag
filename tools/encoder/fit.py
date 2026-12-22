"""What each sign of a match is worth (`WEIGHTS` in crates/crag-find/src/rank.rs), fitted on real prompts.

    python fit.py <the judge program> <the scoreboard's work folder> <a folder for the working files>

The prompts are those bench/perf prepares from the owner's ledger; the right notes are the ones the agent then
opened or cited. They are private: nothing leaves this machine but the weights and the scores printed here, and
the working files are to be deleted afterwards. LoCoMo is not used.

More of what a question asks for never lowers a note, and age never raises one: a free fit sets signs that say
nearly the same against each other, and a note would then lose by having one word more. A prompt is judged by
weights fitted without its fifth of the time line, and what large weights cost is chosen by how well those
held-out prompts are explained.
"""
import datetime, glob, json, os, re, sqlite3, sys
from collections import defaultdict

for v in ("OMP_NUM_THREADS", "MKL_NUM_THREADS"):
    os.environ[v] = "4"
import numpy as np, torch
from judge import SHOWN, ask, quality, row

KEPT = 300                                  # notes of each question the fit looks at, beside the right ones
COSTS = (1e-4, 3e-4, 1e-3, 3e-3, 1e-2, 3e-2)
AGE = 5                                     # the one sign that counts against a note
seconds = lambda t: int(datetime.datetime.fromisoformat(t.replace("Z", "+00:00")).timestamp())


def own(work):
    """The ledger's notes, and each prompt and each first search after one, with the notes gone by then."""
    d = os.path.dirname(max(glob.glob(os.path.join(work, "sets", "*", "own.json")), key=os.path.getmtime))
    db = sqlite3.connect(f"file:{d}/base.db?mode=ro", uri=True)
    live = db.execute("SELECT id, created_at, COALESCE(project,''), COALESCE(subject,''), COALESCE(headline,''), COALESCE(tags,''), content, "
                      "status, superseded_by FROM insights WHERE origin='ledger' AND content != '' AND status NOT IN ('archived','deleted') ORDER BY id").fetchall()
    made = {i: seconds(t) for i, t in db.execute("SELECT id, created_at FROM insights WHERE created_at IS NOT NULL")}
    db.close()
    flat = lambda t: " ".join(" ".join(l for l in t.splitlines() if not l.strip().lower().startswith("refs:")).split())
    notes = [dict(id=i, at=made[i], project=p, subject=s, headline=h, tags=t, body=flat(c)) for i, _, p, s, h, t, c, _, _ in live]
    same = defaultdict(list)
    for x in live:
        if x[3]:
            same[x[2], x[3]].append(x)

    def gone(then):
        """The notes that had been replaced, or had a newer one on their subject."""
        replaced = lambda x: made.get(x[8], then) < then if x[8] else x[7] != "active"
        out = {x[0] for x in live if replaced(x)}
        for group in same.values():
            standing = [x for x in group if made[x[0]] < then and x[0] not in out]
            if standing:
                newest = max(standing, key=lambda x: (x[1], x[0]))
                out |= {x[0] for x in standing if x is not newest}
        return sorted(out)

    prompts, searches = [], []
    for o in json.load(open(f"{d}/own.json", encoding="utf-8")):
        then = seconds(o["ts"])
        said = [t for who, t in o["context"] if who == "assistant"]
        record = []
        for _, p in o["files"]:
            name = " ".join(p.replace("\\", "/").split("/")[-2:])
            record.append(name.rsplit(".", 1)[0] if "." in name else name)
        here = [o["at"], *dict.fromkeys(p for p, _ in o["files"] if p and p != o["at"])]
        q = dict(q=str(o["i"]), now=then, before=then, gone=gone(then), gold=o["gold"], most=KEPT)
        prompts.append(dict(q, prompt=o["prompt"], here=here, record=" ".join([*dict.fromkeys(record), *o["asked"][:2]]),
                            with_reply=o["prompt"] + "\n" + said[-1].strip()[-800:] if said else None))
        if o["queries"]:
            searches.append(dict(q, prompt=o["queries"][0], here=[o["at"]]))
    return notes, prompts, searches


def signs_of(program, notes, docs, questions):
    """For each question: its notes, what each sign says of them, and which are right."""
    out = []
    for q, got in zip(questions, ask(program, notes, docs, questions, "--signs")):
        ids = np.array([r[0] for r in got["rows"]])
        out.append((q, ids, torch.tensor(np.array([r[1] for r in got["rows"]], np.float32)), torch.tensor(np.isin(ids, q["gold"]))))
    return out


def together(questions):
    """The questions that have a right note, in one table: their signs, which notes are right, which rows are notes."""
    questions = [q for q in questions if q[3].any()]
    most = max(len(q[1]) for q in questions)
    x = torch.zeros(len(questions), most, questions[0][2].shape[1])
    right, there = torch.zeros(len(questions), most, dtype=torch.bool), torch.zeros(len(questions), most, dtype=torch.bool)
    for i, (_, ids, signs, gold) in enumerate(questions):
        x[i, :len(ids)], right[i, :len(ids)], there[i, :len(ids)] = signs, gold, True
    return x, right, there


def surprise(w, table):
    """How surprising the right notes of each question are, when a note is as likely as e to its score."""
    x, right, there = table
    score = (x @ w).masked_fill(~there, -1e9)
    return torch.logsumexp(score, 1) - torch.logsumexp(score.masked_fill(~right, -1e9), 1)


def fit(table, cost):
    side = torch.ones(table[0].shape[2])
    side[AGE] = -1
    root = torch.ones(len(side), requires_grad=True)
    opt = torch.optim.LBFGS([root], lr=1, max_iter=200, line_search_fn="strong_wolfe")

    def step():
        opt.zero_grad()
        w = side * root * root
        l = surprise(w, table).mean() + cost * (w * w).sum()
        l.backward()
        return l
    opt.step(step)
    return (side * root * root).detach()


def main(program, work, folder):
    torch.set_num_threads(4)
    os.makedirs(folder, exist_ok=True)
    notes, prompts, searches = own(work)
    print(len(notes), "notes,", len(prompts), "prompts,", len(searches), "searches", flush=True)
    docs = os.path.join(folder, "own.docs")
    prompts, searches = signs_of(program, notes, docs, prompts), signs_of(program, notes, docs, searches)
    order = sorted(x[0]["now"] for x in prompts)
    fold = lambda x: order.index(x[0]["now"]) * 5 // len(order)
    every = prompts + searches
    seen = [together([x for x in every if fold(x) != k]) for k in range(5)]
    unseen = [together([x for x in every if fold(x) == k]) for k in range(5)]
    best = None
    for cost in COSTS:
        by = [fit(t, cost) for t in seen]
        held = float(torch.cat([surprise(w, t) for w, t in zip(by, unseen)]).mean())
        print(f"large weights cost {cost}: held-out surprise {held:.3f}", flush=True)
        if best is None or held < best[0]:
            best = held, cost, by
    _, cost, by = best
    rows = []
    for name, questions in (("own", prompts), ("own-tool", searches)):
        for q, ids, x, _ in questions:
            top = torch.argsort(-(x @ by[fold((q,))]), stable=True)[:SHOWN]
            rows.append(row(name, q, ids[top.numpy()].tolist()))
    json.dump({"rows": rows}, open(os.path.join(folder, "own.rows.json"), "w"))
    for s, name, f in quality.MEASURES:
        if (s, name) in quality.GUARDED and s in ("own", "own-tool"):
            print(f"{s:12} {name:32} {100 * quality.mean(f(r) for r in rows if r['set'] == s):5.1f}%")
    print(f"weights, at {cost}:", ", ".join(f"{x:.3f}" for x in fit(together(every), cost)))


if __name__ == "__main__":
    main(*sys.argv[1:4])
