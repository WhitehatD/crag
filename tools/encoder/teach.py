"""What the large encoder says of part k of n of the texts: the 128 heaviest word pieces of each.

    python teach.py raw/teacher corpus.jsonl.gz k n      writes labels.<k>.npz
"""
import gzip, json, sys, time
import numpy as np, torch
from transformers import AutoModelForMaskedLM, AutoTokenizer

TOP, LONGEST, BATCH = 128, 192, 32


def main(model, corpus, k, n):
    torch.set_num_threads(4)
    with gzip.open(corpus, "rt", encoding="utf-8") as f:
        texts = [json.loads(l)[1] for i, l in enumerate(f) if i % n == k]
    tok = AutoTokenizer.from_pretrained(model)
    m = AutoModelForMaskedLM.from_pretrained(model).eval()
    special = torch.tensor(tok.all_special_ids)
    order = np.argsort([len(t) for t in texts], kind="stable")
    ids, weights = np.zeros((len(texts), TOP), np.uint16), np.zeros((len(texts), TOP), np.float16)
    start = time.time()
    with torch.inference_mode(), torch.autocast("cpu", dtype=torch.bfloat16):
        for b, at in enumerate(range(0, len(texts), BATCH)):
            ix = order[at:at + BATCH]
            e = tok([texts[i] for i in ix], padding=True, truncation=True, max_length=LONGEST, return_tensors="pt")
            said = m(input_ids=e.input_ids, attention_mask=e.attention_mask).logits.float()
            said.masked_fill_(e.attention_mask[..., None] == 0, -1e4)
            v = torch.log1p(torch.log1p(said.amax(1).clamp_min(0)))
            v[:, special] = 0
            w, i = v.topk(TOP, 1)
            ids[ix], weights[ix] = i.numpy().astype(np.uint16), w.numpy().astype(np.float16)
            if b % 200 == 0:
                print(at, "of", len(texts), round(time.time() - start), "s", flush=True)
    np.savez(f"labels.{k}.npz", i=ids, v=weights)
    print("done", len(texts), round(time.time() - start), "s", flush=True)


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2], int(sys.argv[3]), int(sys.argv[4]))
