"""The training texts: a question or a title, the text it belongs to, and which source both are from.

    python corpus.py raw corpus.jsonl.gz

The small encoder learns to say of a text what the large one says. The questions only teach it which
of those things matter most. Every source draws from its own random numbers, so that leaving one out
does not change what is taken of the others.
"""
import collections, glob, gzip, hashlib, html, json, os, random, re, sys
from fetch import path, sources

SENTENCE = re.compile(r"(?<=[.!?])\s+")
one_line = lambda t: " ".join(t.split())


def some_sentences(r, text, most=3, cap=700):
    """One to `most` sentences in a row out of `text`, about as long as a note's."""
    p = [x for x in SENTENCE.split(one_line(text)) if len(x) > 15]
    if not p:
        return None
    i = r.randrange(len(p))
    return " ".join(p[i:i + r.randint(1, most)])[:cap]


def lines(file):
    with gzip.open(file, "rt", encoding="utf-8") as f:
        for l in f:
            yield json.loads(l)


def plain(text):
    return one_line(html.unescape(re.sub(r"<[^>]+>", " ", text)))


def nq(files, r):
    for q, d in lines(files[0]):
        yield q, d


def squad(files, r):
    seen = set()
    for q, d in lines(files[0]):
        if d not in seen:
            seen.add(d)
            yield q, d


def questions(files, r):
    for pair in lines(files[0]):
        for t in pair[:2]:
            title = one_line(t)[:r.choice((60, 90, 120))]
            body = some_sentences(r, t[60:] if len(t) > 200 else t)
            if body:
                yield title, f"{title}\n{body}" if r.random() < .6 else body


def answers(files, r):
    import pyarrow.parquet as pq
    for f in files:
        for b in pq.ParquetFile(f).iter_batches(2000, columns=["question", "answers"]):
            for row in b.to_pylist():
                asked = [s for s in SENTENCE.split(plain(row["question"])) if len(s) > 15]
                if not asked:
                    continue
                q = next((s for s in asked if s.endswith("?")), asked[0])[:200]
                best = max(row["answers"], key=lambda a: a["pm_score"])
                a = some_sentences(r, plain(best["text"]))
                if a:
                    yield q, f"{q[:150]}\n{a}" if r.random() < .3 else a


def code(files, r):
    for q, d in lines(files[0]):
        q, d = one_line(q), d[:r.choice((250, 500, 800))]
        yield q[:200], d if r.random() < .5 else f"{q[:150]}\n{d}"


def first_two(files, r):
    for x in lines(files[0]):
        yield x[0], x[1]


READ = dict(nq=nq, squad=squad, questions=questions, answers=answers, code=code, nli=first_two, wiki=first_two)


def main(raw, out):
    rows, seen = [], set()
    for name, s in sources()["texts"].items():
        r = random.Random(f"crag {name}")
        mine = []
        for q, d in READ[name]([path(raw, name, f) for f in s["files"]], r):
            if len(q) <= 5 or len(d) <= 20:
                continue
            q, d = q[:400], d[:900]
            h = hashlib.sha256(d.encode()).digest()[:12]
            if h not in seen:
                seen.add(h)
                mine.append((q, d, name))
        rows += r.sample(mine, min(s["most"], len(mine)))
    random.Random("crag order").shuffle(rows)
    with gzip.open(out, "wt", encoding="utf-8", compresslevel=4) as f:
        for x in rows:
            f.write(json.dumps(x, ensure_ascii=False) + "\n")
    print(len(rows), "texts", dict(collections.Counter(x[2] for x in rows)), "mean length", sum(len(x[1]) for x in rows) // len(rows))


if __name__ == "__main__":
    main(*sys.argv[1:3])
