"""What training leaves, as the files crates/crag-find reads.

    python export.py words raw ../../crates/crag-find/model              vocab.bin and idf.bin
    python export.py encoder out.pt ../../crates/crag-find/model         encoder.bin
"""
import json, os, struct, sys
import numpy as np

HEADS = 2
SIZE = 30522


def words(raw, out):
    """The vocabulary in the order of its bytes, and what each entry weighs in a question, a byte each."""
    vocab = json.load(open(f"{raw}/teacher/tokenizer.json", encoding="utf-8"))["model"]["vocab"]
    v = sorted((k.encode(), i) for k, i in vocab.items())
    assert len(v) == SIZE
    length = np.array([len(k) for k, _ in v], np.uint8)
    starts = np.concatenate([[0], np.cumsum(length.astype(np.int64))])[::16][:SIZE // 16 + 1].astype("<u4")
    with open(os.path.join(out, "vocab.bin"), "wb") as f:
        f.write(starts.tobytes() + length.tobytes() + np.array([i for _, i in v], "<u2").tobytes() + b"".join(k for k, _ in v))
    asks = np.zeros(SIZE)
    for t, w in json.load(open(f"{raw}/teacher/idf.json", encoding="utf-8")).items():
        if t in vocab:
            asks[vocab[t]] = w
    with open(os.path.join(out, "idf.bin"), "wb") as f:
        f.write(np.clip(np.round(asks / asks.max() * 255), 0, 255).astype(np.uint8).tobytes())


def encoder(pt, out):
    import torch
    from student import SHRINK
    m = {k: v.float().numpy() for k, v in torch.load(pt, map_location="cpu", weights_only=True).items()}
    layers = 1 + max(int(k[2:-3]) for k in m if k.startswith("w.") and k.endswith("q_w"))

    def steps(w, bits):
        """`student.in_steps`, as whole numbers and the size of each row's step."""
        most = 2 ** (bits - 1) - 1
        top = np.maximum(np.abs(w).max(1, keepdims=True), 1e-8)
        best, step = None, top / most
        for c in SHRINK if bits <= 4 else ():
            s = top * c / most
            off = ((np.clip(np.round(w / s), -most, most) * s - w) ** 2).sum(1, keepdims=True)
            step = s if best is None else np.where(off < best, s, step)
            best = off if best is None else np.minimum(best, off)
        return np.clip(np.round(w / step), -most, most).astype(np.int8), step[:, 0]

    with open(os.path.join(out, "encoder.bin"), "wb") as f:
        floats = lambda x: f.write(np.asarray(x, "<f4").tobytes())
        halves = lambda x: f.write(np.asarray(x, "<f2").tobytes())

        def table(w):
            whole, step = steps(w, 8)
            floats(step)
            f.write(whole.tobytes())

        def both(n, as_table):
            (table if as_table else floats)(m[f"w.{n}_w"])
            floats(m[f"w.{n}_b"])

        f.write(b"CENC" + struct.pack("<4I", layers, m["E"].shape[1], HEADS, m["w.0f1_w"].shape[0]))
        whole, step = steps(m["E"], 4)
        halves(step)
        pairs = (whole + 8).astype(np.uint8)
        f.write((pairs[:, 0::2] | pairs[:, 1::2] << 4).tobytes())
        halves(m["B"])
        table(m["P"])
        both("en", False)
        for i in range(layers):
            for n in ("q", "k", "v", "o", "n1", "f1", "f2", "n2"):
                both(f"{i}{n}", not n.startswith("n"))
        both("t", True)
        both("tn", False)
        print("encoder.bin", f.tell(), "bytes,", layers, "layers of", m["E"].shape[1])


if __name__ == "__main__":
    {"words": words, "encoder": encoder}[sys.argv[1]](sys.argv[2], sys.argv[3])
