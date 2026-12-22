"""What PyTorch says of a few invented texts, for crates/crag-find to be held to.

    python parity.py raw out.pt ../../crates/crag-find/tests/parity.json
"""
import json, sys
import torch
from tokenizers import Tokenizer
from export import HEADS
from student import LONGEST, Student, weight

TEXTS = ["The kettle database moved to port 5433.",
         "Café résumé: naïve gate_v2 fails on aarch64-unknown-linux-musl!",
         "Backups\nEach night at 03:00 the ledger is copied to the second disk, 東京 time.",
         "We chose blue-green deploys over rolling ones because rollbacks took nine minutes. " * 16]


def main(raw, pt, out):
    torch.set_num_threads(4)
    m = Student.of_trained(torch.load(pt, map_location="cpu", weights_only=True), HEADS)
    tok = Tokenizer.from_file(f"{raw}/teacher/tokenizer.json")
    tok.no_padding()
    tok.no_truncation()
    rows = []
    for t in TEXTS:
        ids = tok.encode(t).ids
        ids = ids if len(ids) <= LONGEST else ids[:LONGEST - 1] + ids[-1:]
        i = torch.tensor([ids])
        with torch.no_grad():
            v = weight(m(i, torch.ones_like(i)))[0].clone()
        v[:999] = 0                         # marks and placeholders are never kept
        w, c = v.topk(24)
        rows.append(dict(text=t, ids=ids, top=[[int(a), round(float(b), 5)] for a, b in zip(c, w)]))
    with open(out, "w", encoding="utf-8", newline="\n") as f:
        f.write("[\n" + ",\n".join(json.dumps(r, ensure_ascii=False) for r in rows) + "\n]\n")


if __name__ == "__main__":
    main(*sys.argv[1:4])
