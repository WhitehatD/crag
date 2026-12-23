"""The weights and the floor of crates/crag-find/src/pages.rs, from the program's own signs on the open questions.

  python -I fit.py /abs/target/release/examples/pages        crag-find's example `pages`, built for release

Built without the feature `vectors` it gives those of the small program. The weights make the right page as likely as can be among the
pages of its project. How well that goes is said for weights fitted without the question (five parts, two questions about one page in the
same) and without its whole project. Needs numpy and torch."""
import json, os, subprocess, sys, tempfile
import numpy as np, torch

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import worlds  # noqa: E402

KEEP = .02  # how much large weights cost; with a twentieth of it the pages found are the same


def signs(program):
    """For each question: its project, its kind, the places of its right pages, the page that stands for each now, and the signs of all pages."""
    asked, root, out = worlds.lines(worlds.data("open.jsonl")), tempfile.mkdtemp(prefix="fit-"), []
    for k in worlds.NATIVE:
        home, repo, where = worlds.build(root, k)
        mine = [q for q in asked if q["project"] == k]
        said = subprocess.run([program, "--signs", home, repo], input="".join(json.dumps({"id": q["id"], "prompt": q["q"]}) + "\n" for q in mine).encode(), stdout=subprocess.PIPE, check=True)
        for q, l in zip(mine, said.stdout.decode("utf-8").splitlines()):
            rows = json.loads(l)["signs"]
            at = {r[0]: i for i, r in enumerate(rows)}
            now = np.array([at[r[2]] for r in rows])
            right = {int(now[at[where[g]]]) for g in q["gold"] + q["also"]}
            out.append((k, q["kind"], right, now, np.array([r[1] for r in rows], np.float64)))
    return out


def score(row, w):
    """Of each page by its signs; one that was replaced gives its score to the page that stands for it."""
    own = torch.from_numpy(row[4]) @ w
    return torch.full_like(own, -torch.inf).scatter_reduce(0, torch.from_numpy(row[3]), own, "amax")


def like(row, w):
    s = score(row, w)
    return torch.logsumexp(s[sorted(row[2])], 0) - torch.logsumexp(s, 0)


def right(row, w, n=3):
    return bool(row[2] & set(score(row, w).topk(min(n, len(row[4]))).indices.tolist()))


def fit(rows, spread, sign):
    v = torch.full((5,), .5, dtype=torch.double, requires_grad=True)
    o = torch.optim.LBFGS([v], max_iter=200, line_search_fn="strong_wolfe")

    def loss():
        o.zero_grad()
        l = -torch.stack([like(r, v.abs() * sign / spread) for r in rows]).mean() + KEEP * (v ** 2).sum()
        l.backward()
        return l
    o.step(loss)
    return (v.abs() * sign / spread).detach()


def main(program):
    rows = signs(program)
    answered = [r for r in rows if r[1] == "answerable"]
    spread = torch.from_numpy(np.concatenate([r[4] - r[4].mean(0) for r in answered]).std(0))
    network = bool(np.max([r[4][:, 2].max() for r in rows]) > 0)
    # More of a sign may not count against a page; the number of its passages may do only that, and says nothing without the network.
    sign = torch.tensor([1., 1., 1., 1., -1.] if network else [1., 1., 0., 0., 0.], dtype=torch.double)
    spread = spread.clamp_min(1e-9)
    for name, part in (("the question's fifth", lambda r: (min(r[2]) * 2654435761 >> 7 & 0xffff) % 5), ("its project", lambda r: r[0])):
        by = {p: fit([r for r in answered if part(r) != p], spread, sign) for p in sorted({part(r) for r in answered})}
        got = [(right(r, by[part(r)]), right(r, by[part(r)], 1), float(like(r, by[part(r)]))) for r in answered]
        print(f"fitted without {name}: right among three {sum(g[0] for g in got)} of {len(got)}, first {sum(g[1] for g in got)}, likelihood {np.mean([g[2] for g in got]):.3f}")
    w = fit(answered, spread, sign)
    print("WEIGHTS", [round(x, 3) for x in w.tolist()], "right among three", sum(right(r, w) for r in answered))

    def top(r):
        return r[4][:, 2].max() if network else r[4][:, 0].max() / np.log1p(len(r[4]))
    best = sorted((top(r) for r in answered), reverse=True)
    for lets in (268, 265, 262, 260, 258, 256, 252):
        f = best[lets - 1]
        print(f"FLOOR {f:.4f}: lets {lets} of {len(best)} through, right {sum(right(r, w) and top(r) >= f for r in answered)}, quiet {sum(top(r) < f for r in rows if r[1] == 'silence')} of 60")


if __name__ == "__main__":
    main(sys.argv[1])
