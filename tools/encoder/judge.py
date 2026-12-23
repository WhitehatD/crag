"""Does the ranking find the right fact? The 630 questions of LoCoMo that bench/perf asks, about the 1,210
facts of the same five conversations, each a note.

    cargo build --release -p crag-find --example judge
    python judge.py <the judge program> locomo10.json new.rows.json [old.rows.json] [--near together|ahead]

With `--near` the notes are ranked by what they mean as well; none of these questions has a reply before it.

The rows are those of bench/perf's quality guard, and so are the measures and the verdicts. A prompt is shown
five notes, and so is a search. LoCoMo is CC BY-NC 4.0: it judges, and nothing is trained on it or fitted to it.
"""
import json, os, re, subprocess, sys
from collections import defaultdict

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "..", "bench", "perf"))
import quality  # noqa: E402

SHOWN = 5
SAVED_AT = 1_790_000_000


def ask(program, notes, docs, questions, *more, threads=4):
    """What `program` finds for each of `questions` in `notes`. As the encoder reads them, the notes are kept in `docs`."""
    text = docs + ".notes"
    with open(text, "w", encoding="utf-8", newline="\n") as f:
        f.writelines(json.dumps(n, ensure_ascii=False) + "\n" for n in notes)
    asked = "".join(json.dumps(q, ensure_ascii=False) + "\n" for q in questions)
    r = subprocess.run([program, text, docs, str(threads), *more], input=asked.encode(), stdout=subprocess.PIPE, check=True)
    return [json.loads(l) for l in r.stdout.decode().splitlines()]


def locomo(path, conversations):
    """The facts of `conversations` as notes, and the questions about them with the facts that answer each."""
    data = json.load(open(path, encoding="utf-8"))
    notes, questions = [], []
    for c in conversations:
        of = defaultdict(set)
        for text, date, turns, who in quality.facts_of(data[c]):
            n = len(notes) + 1
            notes.append(dict(id=n, at=SAVED_AT, project=f"locomo-{c}", subject=f"{who.lower()}.fact{n}", headline=text[:200], tags="",
                              body=" ".join(f"{text} (from the conversation of {date})".split())))
            for t in turns:
                of[t].add(n)
        for i, qa in enumerate(data[c]["qa"]):
            gold = set().union(*(of.get(t, set()) for t in qa.get("evidence", []))) if qa["category"] != 5 else set()
            if gold:
                questions.append(dict(q=f"{c}:{i}", prompt=qa["question"], here=[f"locomo-{c}"], now=SAVED_AT, most=SHOWN, gold=sorted(gold)))
    return notes, questions


def row(set_, q, shown):
    return dict(set=set_, q=f"{set_}:{q['q']}", gold=q["gold"], shown=shown, named=[], tokens=1, quotes=0, failed=False)


def tell(compared):
    for c in compared:
        if c["guarded"]:
            print(f"{c['set']:12} {c['name']:32} n={c['n']:4} {100 * c['old']:5.1f} -> {100 * c['new']:5.1f}  {100 * c['change']:+5.1f} "
                  f"[{100 * c['low']:+.1f} {100 * c['high']:+.1f}]  {c['moved']} moved  {c['verdict']}")


def main(program, path, out, old=None, near=None):
    notes, questions = locomo(path, range(quality.SAVED))
    docs, meant = out + ".docs", out + ".vectors"
    for kept in (docs, meant):
        if os.path.exists(kept):
            os.remove(kept)
    rows = []
    for q, got in zip(questions, ask(program, notes, docs, questions, *(["--near", meant, near] if near else []))):
        rows += [row("locomo", q, got["ids"]), row("locomo-tool", q, got["ids"])]
    json.dump({"rows": rows}, open(out, "w"))
    print(len(notes), "facts,", len(questions), "questions")
    for s, name, f in quality.MEASURES:
        if (s, name) in quality.GUARDED and s in ("locomo", "locomo-tool"):
            print(f"{s:12} {name:32} {100 * quality.mean(f(r) for r in rows if r['set'] == s):5.1f}%")
    if old:
        tell(quality.compare(json.load(open(old))["rows"], rows))


if __name__ == "__main__":
    argv = sys.argv[1:]
    near = argv.index("--near") if "--near" in argv else len(argv)
    main(*argv[:near], near=argv[near + 1] if argv[near:] else None)
