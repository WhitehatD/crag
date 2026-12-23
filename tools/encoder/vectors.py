"""granite-embedding-107m-multilingual (Apache-2.0) cut down to what crates/crag-find/src/vectors.rs reads.

    python vectors.py ../../crates/crag-find/model/vectors.bin [parity.json]

Nothing is trained. Kept are the vocabulary entries most used in open text of English, German and Dutch
(Wikipedia, CC BY-SA, only counted) and in people's own questions (the Stack Exchange and Natural Questions
files of sources.json, only counted), and every weight in one of sixteen steps.
"""
import collections, gzip, json, os, struct, sys, urllib.request
import numpy as np, torch
from huggingface_hub import HfFileSystem, hf_hub_download
from transformers import AutoModel, AutoTokenizer

NAME = "ibm-granite/granite-embedding-107m-multilingual"
AT = dict(revision="d6cffd338414d6a1c1f5decfad5fec62eebc90d5")
MOST, PLACES, GROUP = 20000, 256, 32        # entries of each language; the longest text; weights that share a step
SHRINK = (1., .88, .77, .67, .58)
HERE = os.path.dirname(os.path.abspath(__file__))


def counts(tok):
    if os.path.exists("counts.json"):
        return {k: collections.Counter({int(a): b for a, b in v.items()}) for k, v in json.load(open("counts.json")).items()}
    import pyarrow.parquet as pq
    out, fs = {}, HfFileSystem()
    for lang in ("en", "de", "nl"):
        c = out[lang] = collections.Counter()
        with fs.open(sorted(fs.glob(f"datasets/wikimedia/wikipedia/20231101.{lang}/*.parquet"))[-1]) as h:
            g = pq.ParquetFile(h)
            for r in range(g.num_row_groups):
                for ids in tok([t[:3000] for t in g.read_row_group(r, columns=["text"])["text"].to_pylist()], add_special_tokens=False)["input_ids"]:
                    c.update(ids)
                if c.total() > 3e6:
                    break
    c = out["se"] = collections.Counter()
    texts = json.load(open(os.path.join(HERE, "sources.json"), encoding="utf-8"))["texts"]
    for name in ("questions", "nq"):
        for f in texts[name]["files"]:
            with gzip.open(urllib.request.urlretrieve(f["url"])[0], "rt", encoding="utf-8") as h:
                rows = [" ".join(json.loads(l)[:2])[:1500] for l, _ in zip(h, range(60000))]
            for a in range(0, len(rows), 1000):
                for ids in tok(rows[a:a + 1000], add_special_tokens=False)["input_ids"]:
                    c.update(ids)
    json.dump({k: dict(v) for k, v in out.items()}, open("counts.json", "w"))
    return out


def short(x):
    """The upper half of a float, which is what a step is kept as."""
    return ((np.asarray(x, "<f4").view("<u4") + 0x8000) >> 16).astype("<u2")


def whole(s):
    return (s.astype("<u4") << 16).view("<f4")


def steps(w, group):
    """Weights as whole numbers from -7 to 7, and the size of a step for each `group` of a row."""
    x = np.asarray(w, np.float32).reshape(-1, group)
    top, best = np.maximum(np.abs(x).max(1, keepdims=True), 1e-8), None
    for c in SHRINK:
        s = whole(short(top * c / 7))
        n = np.clip(np.round(x / s), -7, 7)
        off = ((n * s - x) ** 2).sum(1, keepdims=True)
        if best is None:
            best, num, step = off, n, s
        else:
            take = off < best
            num, step, best = np.where(take, n, num), np.where(take, s, step), np.minimum(best, off)
    return num.astype(np.int8), step


def fine(w):
    """The places in a text need finer steps: 255 of them, one size for each row."""
    step = whole(short(np.abs(w).max(1, keepdims=True) / 127))
    return np.clip(np.round(w / step), -127, 127).astype(np.int8), step


def nibbles(num):
    """Two weights a byte: of each 32, the first sixteen in the low halves and the others in the high ones."""
    x = (num.reshape(-1, 32) + 8).astype(np.uint8)
    return (x[:, :16] | x[:, 16:] << 4).tobytes()


def main(out, parity=None):
    tok, m = AutoTokenizer.from_pretrained(NAME, **AT), AutoModel.from_pretrained(NAME, **AT).eval().float()
    voc = json.load(open(hf_hub_download(NAME, "tokenizer.json", **AT), encoding="utf-8"))["model"]["vocab"]
    used = counts(tok)
    keep = {i for l in ("se", "en", "de", "nl") for i, _ in used[l].most_common(MOST)}
    keep |= {i for i, (p, _) in enumerate(voc) if len(p) == 1 and (ord(p) < 0x250 or p == "▁")}
    keep = sorted(keep - {0, 1, 2, 3, 250001}, key=lambda i: voc[i][0].encode())
    text = [voc[i][0].encode() for i in keep]
    assert max(map(len, text)) < 256
    rows = keep + [0, 2, 3]                 # begins, ends, unknown
    s = {k: v.numpy() for k, v in m.state_dict().items()}
    size, layers = s["embeddings.word_embeddings.weight"].shape[1], m.config.num_hidden_layers
    with open(out, "wb") as f:
        floats = lambda x: f.write(np.asarray(x, "<f4").tobytes())
        f.write(b"CVEC" + struct.pack("<6I", len(keep), size, layers, m.config.num_attention_heads, m.config.intermediate_size, PLACES))
        length = np.array([len(t) for t in text], np.uint8)
        f.write(np.concatenate([[0], np.cumsum(length.astype(np.int64))])[::16][:len(keep) // 16 + 1].astype("<u4").tobytes())
        f.write(length.tobytes())
        floats([voc[i][1] for i in keep])
        f.write(struct.pack("<I", int(length.sum())) + b"".join(text))

        def table(w, group):
            num, step = steps(w, group)
            f.write(short(step).tobytes() + nibbles(num))

        table(s["embeddings.word_embeddings.weight"][rows], size)
        num, step = fine(s["embeddings.position_embeddings.weight"][2:2 + PLACES] + s["embeddings.token_type_embeddings.weight"][0])
        f.write(short(step).tobytes() + num.tobytes())
        floats(s["embeddings.LayerNorm.weight"]), floats(s["embeddings.LayerNorm.bias"])
        for i in range(layers):
            for n in ("attention.self.query", "attention.self.key", "attention.self.value", "attention.output.dense", "attention.output.LayerNorm",
                      "intermediate.dense", "output.dense", "output.LayerNorm"):
                w = s[f"encoder.layer.{i}.{n}.weight"]
                floats(w) if "Norm" in n else table(w, GROUP)
                floats(s[f"encoder.layer.{i}.{n}.bias"])
        print(out, f.tell(), "bytes,", len(keep), "entries")
    if parity:
        with open(parity, "w", encoding="utf-8", newline="\n") as f:
            f.writelines(json.dumps(x, ensure_ascii=False) + "\n" for x in says(m, voc, keep, rows, size))


TEXTS = ["The kettle listens on port 5433.", "Why does the staging login lock me out after 8 wrong tries?", "Wo hängt der Schlüssel für das Sägewerk?",
         "Hoe lang bewaren we de meetgegevens van de grot?", "Café 'Zur Höhle': 3 × 7 = 21 € (naïve, isn't it?)", "gate_v2 --dry-run=client && ./run.sh | tee log.txt",
         "# Backups\n\n- The database is copied to the second disk at 03:00.\n- **Kept for:** 90 days, and one a month for 3 years.", "x", "日本 and 🦀 crabs",
         "The Teacup drains completely about twice a year within 3 hours, and nobody knows where to." * 3]


def says(m, voc, keep, rows, size):
    """What the network says with the same rounded weights: the entries that go in, and the vector that comes out."""
    from tokenizers import Tokenizer
    tk = json.load(open(hf_hub_download(NAME, "tokenizer.json", **AT), encoding="utf-8"))
    tk["model"]["vocab"], tk["model"]["unk_id"] = [voc[i] for i in keep] + [["<unk>", 0.0]], len(keep)
    tk["post_processor"], tk["added_tokens"] = None, []
    cut = Tokenizer.from_str(json.dumps(tk))
    with torch.no_grad():
        for n, w in m.named_parameters():
            if w.dim() != 2 or "pooler" in n:
                continue
            if "token_type" in n:
                w.zero_()
            elif "embeddings" in n:
                if "position" in n:
                    x = w[2:2 + PLACES] + first
                    num, step = fine(x.numpy())
                    w[2:2 + PLACES] = torch.from_numpy(num * step).reshape(x.shape)
                else:
                    num, step = steps(w[rows].numpy(), size)
                    w[rows], first = torch.from_numpy(num * step).reshape(len(rows), size), m.embeddings.token_type_embeddings.weight[0].clone()
            else:
                num, step = steps(w.numpy(), GROUP)
                w.copy_(torch.from_numpy(num * step).reshape(w.shape))
        for t in TEXTS:
            mine = [len(keep)] + [i if i < len(keep) else len(keep) + 2 for i in cut.encode(t).ids] + [len(keep) + 1]
            v = m(input_ids=torch.tensor([[rows[i] for i in mine]])).last_hidden_state[0, 0]
            yield {"text": t, "ids": mine, "vector": [round(float(x), 4) for x in v / v.norm()]}


if __name__ == "__main__":
    main(*sys.argv[1:])
