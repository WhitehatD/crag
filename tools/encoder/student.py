"""The small encoder, written out so that crates/crag-find/src/encoder.rs can follow it line by line."""
import torch, torch.nn as nn, torch.nn.functional as F

LONGEST = 192                               # word pieces it reads of a text
SHRINK = (1., .88, .77, .67, .58)           # how much of a row's range its sixteen steps may cover


def in_steps(w, bits):
    """`w` as it is stored: each row in whole steps of a size of its own. Gradients pass straight through."""
    most = 2 ** (bits - 1) - 1
    d = w.detach()
    top = d.abs().amax(1, keepdim=True).clamp_min(1e-8)
    best, step = None, top / most
    if bits <= 4:
        for c in SHRINK:
            s = top * c / most
            off = ((d / s).round().clamp(-most, most) * s - d).pow(2).sum(1, keepdim=True)
            if best is None:
                best, step = off, s
            else:
                step = torch.where(off < best, s, step)
                best = torch.minimum(best, off)
    return w + ((d / step).round().clamp(-most, most) * step - d)


class Student(nn.Module):
    """A BERT of a few layers. Its output is one number a vocabulary entry: the most any piece of the text gives it."""

    # What a layer is called here, and in a checkpoint of BERT.
    LAYER = dict(q="attention.self.query", k="attention.self.key", v="attention.self.value", o="attention.output.dense",
                 n1="attention.output.LayerNorm", f1="intermediate.dense", f2="output.dense", n2="output.LayerNorm")

    def __init__(self, layers, dim, heads):
        super().__init__()
        self.layers, self.dim, self.heads = layers, dim, heads
        self.word_bits = self.bits = 0      # 0 is unrounded
        self.E = self.P = self.B = None
        self.w = nn.ParameterDict()

    @classmethod
    def of_bert(cls, state, layers, dim, heads):
        s = cls(layers, dim, heads)
        state = {k.replace("gamma", "weight").replace("beta", "bias") if "LayerNorm" in k else k: v.float() for k, v in state.items()}
        take = lambda k: nn.Parameter(state[k].clone())
        s.E = take("bert.embeddings.word_embeddings.weight")
        s.P = nn.Parameter(state["bert.embeddings.position_embeddings.weight"][:LONGEST] + state["bert.embeddings.token_type_embeddings.weight"][0])
        s.B = take("cls.predictions.bias")
        names = {"en": "bert.embeddings.LayerNorm", "t": "cls.predictions.transform.dense", "tn": "cls.predictions.transform.LayerNorm"}
        for i in range(layers):
            names.update({f"{i}{n}": f"bert.encoder.layer.{i}.{k}" for n, k in cls.LAYER.items()})
        for n, k in names.items():
            s.w[n + "_w"], s.w[n + "_b"] = take(k + ".weight"), take(k + ".bias")
        return s

    @classmethod
    def of_trained(cls, state, heads):
        """A finished encoder, rounded as it is shipped."""
        s = cls(1 + max(int(k[2:-3]) for k in state if k.startswith("w.") and k.endswith("q_w")), state["E"].shape[1], heads)
        s.E, s.P, s.B = (nn.Parameter(state[k]) for k in "EPB")
        s.w = nn.ParameterDict({k[2:]: v for k, v in state.items() if k.startswith("w.")})
        s.word_bits, s.bits = 4, 8
        s.P.data = in_steps(s.P.data, 8)
        return s

    def dense(self, n, x):
        w = self.w[n + "_w"]
        return F.linear(x, in_steps(w, self.bits) if self.bits else w, self.w[n + "_b"])

    def norm(self, n, x):
        return F.layer_norm(x, (self.dim,), self.w[n + "_w"], self.w[n + "_b"], 1e-12)

    def read(self, ids, mask, words):
        n, t = ids.shape
        x = self.norm("en", F.embedding(ids, words) + self.P[:t])
        seen = mask[:, None, None, :] != 0
        split = lambda y: y.view(n, t, self.heads, self.dim // self.heads).transpose(1, 2)
        for i in range(self.layers):
            q, k, v = (split(self.dense(f"{i}{c}", x)) for c in "qkv")
            a = F.scaled_dot_product_attention(q, k, v, attn_mask=seen).transpose(1, 2).reshape(n, t, self.dim)
            x = self.norm(f"{i}n1", x + self.dense(f"{i}o", a))
            x = self.norm(f"{i}n2", x + self.dense(f"{i}f2", F.gelu(self.dense(f"{i}f1", x))))
        return self.norm("tn", F.gelu(self.dense("t", x)))

    def forward(self, ids, mask, only=None):
        """The raw score of each vocabulary entry (of `only`, when given)."""
        words = in_steps(self.E, self.word_bits) if self.word_bits else self.E
        h = self.read(ids, mask, words)
        rows, bias = (words, self.B) if only is None else (words[only], self.B[only])
        return (h @ rows.T).float().masked_fill(mask[..., None] == 0, -1e4).amax(1) + bias


def weight(raw):
    """What a raw score is worth: nothing below nought, and less and less for more."""
    return torch.log1p(torch.log1p(F.relu(raw)))
