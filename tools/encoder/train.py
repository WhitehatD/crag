"""Teach the small encoder what the large one says of a text. Processor only, on public text only.

    MALLOC_ARENA_MAX=2 python train.py raw corpus.jsonl.gz out.pt      with every labels.<k>.npz beside it

For each batch: the weights should be the large encoder's (squared error, more where it says anything), and so
should the order in which the batch's questions rank the batch's texts. The last `--rounded` steps train the
network as it is stored, in whole steps of four and eight bits.
"""
import argparse, glob, gzip, json, os, time
import numpy as np, torch, torch.nn.functional as F
from transformers import AutoTokenizer
from student import LONGEST, Student, weight

HELD = 2000                                 # texts never trained on
QUESTION = 64                               # word pieces read of a question


def cut(tok, texts, most, **k):
    ids, ends = [], [0]
    for i in range(0, len(texts), 20000):
        for r in tok(texts[i:i + 20000], truncation=True, max_length=most, **k)["input_ids"]:
            ids.append(np.array(r, np.uint16))
            ends.append(ends[-1] + len(r))
    return np.concatenate(ids), np.array(ends)


def load(tok, corpus):
    if not os.path.exists("pieces.npz"):
        with gzip.open(corpus, "rt", encoding="utf-8") as f:
            rows = [json.loads(l)[:2] for l in f]
        parts = [np.load(f"labels.{k}.npz") for k in range(len(glob.glob("labels.*.npz")))]
        top = parts[0]["i"].shape[1]
        ids, w = np.zeros((len(rows), top), np.uint16), np.zeros((len(rows), top), np.float16)
        for k, p in enumerate(parts):
            ids[k::len(parts)], w[k::len(parts)] = p["i"], p["v"]
        d, de = cut(tok, [r[1] for r in rows], LONGEST)
        q, qe = cut(tok, [r[0] for r in rows], QUESTION, add_special_tokens=False)
        np.savez("pieces.npz", d=d, de=de, q=q, qe=qe, i=ids, w=w)
    z = np.load("pieces.npz")
    return tuple(z[k] for k in ("d", "de", "q", "qe", "i", "w"))


def pad(ix, ids, ends, most):
    n = np.minimum(ends[ix + 1] - ends[ix], most)
    out = np.zeros((len(ix), max(1, int(n.max()))), np.int64)
    mask = np.zeros_like(out)
    for r, i in enumerate(ix):
        out[r, :n[r]] = ids[ends[i]:ends[i] + n[r]]
        mask[r, :n[r]] = 1
    return torch.from_numpy(out), torch.from_numpy(mask)


def main():
    p = argparse.ArgumentParser()
    p.add_argument("raw"); p.add_argument("corpus"); p.add_argument("out")
    p.add_argument("--steps", type=int, default=10000); p.add_argument("--rounded", type=int, default=2500)
    p.add_argument("--batch", type=int, default=128); p.add_argument("--rate", type=float, default=1.5e-3)
    p.add_argument("--read", type=int, default=128, help="word pieces of a text, while training")
    p.add_argument("--others", type=int, default=1500, help="entries nobody named that a batch is also judged on")
    p.add_argument("--judge", help="a finished encoder to judge on the held-out texts, and no training")
    a = p.parse_args()
    torch.set_num_threads(4)
    torch.manual_seed(0)
    rng = np.random.default_rng(1)
    tok = AutoTokenizer.from_pretrained(f"{a.raw}/teacher")
    d, de, q, qe, ti, tw = load(tok, a.corpus)
    n = len(ti)
    special = torch.tensor(tok.all_special_ids)
    vocab = tok.get_vocab()
    asks = torch.zeros(len(vocab))          # what each entry is worth in a question
    for t, w in json.load(open(f"{a.raw}/teacher/idf.json", encoding="utf-8")).items():
        if t in vocab:
            asks[vocab[t]] = w

    def held(m):
        """1,500 unseen questions, each against their 1,500 texts: 1/rank of its own text, and how often it is
        first. By the text's own words, by the large encoder, by this one, and by its 64 heaviest entries."""
        k, step = 1500, 25
        ix = np.arange(n - HELD, n - HELD + k)
        ids, mask = pad(ix, q, qe, QUESTION)
        want = torch.zeros(k, len(asks)).scatter_(1, ids, mask.float()) * asks
        want[:, special] = 0
        by = {x: torch.zeros(k, k) for x in ("words", "teacher", "student", "top 64")}
        with torch.inference_mode(), torch.autocast("cpu", dtype=torch.bfloat16):
            for c in range(0, k, step):
                j, to = ix[c:c + step], slice(c, c + step)
                ids, mask = pad(j, d, de, LONGEST)
                x = weight(m(ids, mask)).float()
                x[:, special] = 0
                top, none = x.topk(64, 1), torch.zeros_like(x)
                by["student"][:, to] = want @ x.T
                by["top 64"][:, to] = want @ none.scatter(1, top.indices, top.values).T
                by["words"][:, to] = want @ none.scatter(1, ids, 1.).T
                by["teacher"][:, to] = want @ none.scatter(1, torch.from_numpy(ti[j].astype(np.int64)), torch.from_numpy(tw[j].astype(np.float32))).T
        out = []
        for x, s in by.items():
            above = (s > s.diagonal()[:, None]).sum(1).float()
            out.append(f"{x} {(1 / (1 + above)).mean():.3f}/{(above == 0).float().mean():.3f}")
        return ", ".join(out)

    if a.judge:
        print(a.judge, held(Student.of_trained(torch.load(a.judge, map_location="cpu", weights_only=True), 2)))
        return
    cfg = json.load(open(f"{a.raw}/base/config.json"))
    m = Student.of_bert(torch.load(f"{a.raw}/base/pytorch_model.bin", map_location="cpu", weights_only=True),
                        cfg["num_hidden_layers"], cfg["hidden_size"], cfg["num_attention_heads"])
    opt = torch.optim.AdamW([dict(params=[x for x in m.parameters() if x.dim() > 1], weight_decay=.01),
                             dict(params=[x for x in m.parameters() if x.dim() <= 1], weight_decay=0)], lr=a.rate, betas=(.9, .98), fused=True)
    matters = (asks / asks.max()) ** 2 + .03
    matters[special] = 0
    long = np.minimum(np.diff(de), a.read)
    print(n, "texts;", held(m), flush=True)
    start, step, run = time.time(), 0, None
    while step < a.steps:
        order, block = rng.permutation(n - HELD), a.batch * 40
        for b in range(0, len(order) - block + 1, block):
            # Texts of about one length go together, so that little is padding.
            o = order[b:b + block]
            o = o[np.argsort(long[o])]
            batches = [o[i:i + a.batch] for i in range(0, block, a.batch)]
            rng.shuffle(batches)
            for ix in batches:
                if step >= a.steps:
                    break
                if step == a.steps - a.rounded:
                    m.word_bits, m.bits = 4, 8
                    print("rounded from here", flush=True)
                ids, mask = pad(ix, d, de, a.read)
                qi, qm = pad(ix, q, qe, QUESTION)
                i, w = torch.from_numpy(ti[ix].astype(np.int64)), torch.from_numpy(tw[ix].astype(np.float32))
                # The entries somebody named, and some of those nobody did, which stand for the rest.
                named = torch.zeros(len(asks), dtype=torch.bool)
                for x in (i, qi, ids):
                    named[x.flatten()] = True
                rest = (~named).nonzero()[:, 0]
                other = rest[torch.randperm(len(rest))[:a.others]]
                only = torch.cat([named.nonzero()[:, 0], other])
                at = torch.full((len(asks),), -1)
                at[only] = torch.arange(len(only))
                care = matters[only].clone()
                care[-len(other):] *= min(4., len(rest) / max(1, len(other)))
                want = torch.zeros(len(ix), len(only)).scatter_(1, at[i], w)
                ask = torch.zeros(len(ix), len(only)).scatter_(1, at[qi], qm.float()) * asks[only]
                bad = torch.isin(only, special)
                want[:, bad] = 0
                ask[:, bad] = 0
                with torch.autocast("cpu", dtype=torch.bfloat16):
                    raw = m(ids, mask, only)
                got = weight(raw)
                # Below nought nothing is learned, so an entry that should be there gets a small pull upwards.
                near = torch.where(raw > 0, got, torch.where(want > 0, .1 * raw.clamp_min(-20), torch.zeros_like(raw)))
                error = ((near - want) ** 2 * care * (1 + 3 * (want > 0))).sum(1).mean()
                x, y = ask @ want.T / 2., ask @ got.T / 2.
                ranks = sum(F.kl_div(F.log_softmax(s, 1), F.log_softmax(t, 1), log_target=True, reduction="batchmean") for t, s in ((x, y), (x.T, y.T)))
                for g in opt.param_groups:
                    g["lr"] = a.rate * min(1, (step + 1) / 400) * (.02 + .98 * max(0., 1 - (step + 1) / a.steps))
                opt.zero_grad(set_to_none=True)
                (error + ranks).backward()
                torch.nn.utils.clip_grad_norm_(m.parameters(), 1.)
                opt.step()
                step += 1
                now = np.array([error.item(), ranks.item()])
                run = now if run is None else run * .98 + now * .02
                if step == 100 or step % 500 == 0:
                    print(step, "of", a.steps, "error %.3f, order %.3f," % tuple(run), round(time.time() - start), "s", flush=True)
                if step % 2000 == 0 or step == a.steps:
                    torch.save({k: v.detach().clone() for k, v in m.state_dict().items()}, a.out + ".part")
                    os.replace(a.out + ".part", a.out)
                    print(step, held(m), flush=True)


if __name__ == "__main__":
    main()
