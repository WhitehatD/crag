"""The README charts, drawn from the measured numbers in bench/README.md.
Writes assets/{chart,cost,stats}-{light,dark}.svg. Run: python bench/charts.py"""
import math
import os

OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "assets")
FONT = "Inter, -apple-system, BlinkMacSystemFont, 'Segoe UI', Helvetica, Arial, sans-serif"
THEMES = {
    "light": dict(ink="#0b0b0b", soft="#6b6a66", crag="#0891B2", other="#d9d8d2", rule="#ecebe6", dot="#a3a29c"),
    "dark": dict(ink="#f0efec", soft="#9a9993", crag="#22D3EE", other="#3a3a37", rule="#262624", dot="#6b6a66"),
}

# Needed note among the 20 each memory returns, 233 real agent prompts.
DEPTH = [("crag", 41.3), ("ai-memory", 33.0), ("Vector search", 24.3), ("Zep", 22.6)]
# Wall-clock seconds to load the same 4,543 notes, and the extra LLM calls it took.
LOAD = {"crag": (120, "0"), "ai-memory": (29, "0"), "Mem0": (3600, "~4,500"), "Zep": (21600, "~27,000")}
STATS = [("2 in 5", "prompts already had the", "note the agent needed"),
         ("0", "LLM calls to remember.", "Zep made 27,000."),
         ("180×", "faster to load than Zep:", "2 min against 6 hours"),
         ("6", "agents, one memory:", "Claude Code, Codex…")]


def svg(w, h, label, body):
    return "\n".join([f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w} {h}" width="{w}" height="{h}" '
                      f'font-family="{FONT}" role="img" aria-label="{label}">', *body, "</svg>"])


def title(c, head, sub):
    return [f'<text x="0" y="22" font-size="17" font-weight="600" fill="{c["ink"]}">{head}</text>',
            f'<text x="0" y="44" font-size="13" fill="{c["soft"]}">{sub}</text>']


def bars(c):
    W, LEFT, TOP, BAR, GAP = 640, 128, 64, 34, 16
    H = TOP + len(DEPTH) * (BAR + GAP) + 4
    span, peak = W - LEFT - 70, DEPTH[0][1]
    s = title(c, "The note your agent needs, found before it asks",
              "Among the 20 notes each memory returns · 233 real agent prompts")
    for i, (name, v) in enumerate(DEPTH):
        y, w = TOP + i * (BAR + GAP), span * v / peak
        fill, ink, wt = (c["crag"], c["ink"], 700) if name == "crag" else (c["other"], c["soft"], 500)
        s.append(f'<text x="{LEFT - 16}" y="{y + BAR / 2 + 5}" font-size="15" text-anchor="end" '
                 f'font-weight="{wt}" fill="{ink}">{name}</text>')
        s.append(f'<rect x="{LEFT}" y="{y}" width="{w:.1f}" height="{BAR}" rx="5" fill="{fill}"/>')
        s.append(f'<text x="{LEFT + w + 10:.1f}" y="{y + BAR / 2 + 5}" font-size="15" '
                 f'font-weight="{wt}" fill="{ink}">{v:.1f}%</text>')
    label = "Needed note among the 20 each memory returns: " + ", ".join(f"{n} {v:.1f}%" for n, v in DEPTH)
    return svg(W, H, label, s)


def cost(c):
    """Results against the time it took to load the notes, log scale: higher is better, left is cheaper."""
    W, H, X0, X1, Y0, Y1 = 640, 380, 52, 610, 330, 78
    lo, hi = math.log10(10), math.log10(36000)
    found = dict(DEPTH)
    x = lambda sec: X0 + (math.log10(sec) - lo) / (hi - lo) * (X1 - X0)
    y = lambda pct: Y0 - pct / 50 * (Y0 - Y1)
    s = title(c, "Finds more, costs a fraction",
              "Needed note among the 20 returned, against the time to load the same 4,543 notes")
    for pct in (0, 10, 20, 30, 40, 50):
        s.append(f'<line x1="{X0}" x2="{X1}" y1="{y(pct):.1f}" y2="{y(pct):.1f}" stroke="{c["rule"]}"/>')
        s.append(f'<text x="{X0 - 10}" y="{y(pct) + 4:.1f}" font-size="12" text-anchor="end" '
                 f'fill="{c["soft"]}">{pct}%</text>')
    for sec, tick in ((10, "10 s"), (60, "1 min"), (600, "10 min"), (3600, "1 h"), (36000, "10 h")):
        s.append(f'<text x="{x(sec):.1f}" y="{Y0 + 22}" font-size="12" text-anchor="middle" '
                 f'fill="{c["soft"]}">{tick}</text>')
    s.append(f'<text x="{X1}" y="{Y0 + 44}" font-size="12" text-anchor="end" fill="{c["soft"]}">'
             f'time to load, log scale →</text>')
    for name, (sec, calls) in LOAD.items():
        if name not in found:
            continue
        px, py, me = x(sec), y(found[name]), name == "crag"
        fill, ink, wt = (c["crag"], c["ink"], 700) if me else (c["dot"], c["soft"], 500)
        s.append(f'<circle cx="{px:.1f}" cy="{py:.1f}" r="{8 if me else 6}" fill="{fill}"/>')
        anchor, dx = ("end", -14) if px > X1 - 120 else ("start", 14)
        s.append(f'<text x="{px + dx:.1f}" y="{py - 2:.1f}" font-size="15" font-weight="{wt}" '
                 f'text-anchor="{anchor}" fill="{ink}">{name} {found[name]:.1f}%</text>')
        s.append(f'<text x="{px + dx:.1f}" y="{py + 15:.1f}" font-size="12" text-anchor="{anchor}" '
                 f'fill="{c["soft"]}">{calls} LLM calls</text>')
    label = "Results against time to load: " + ", ".join(
        f"{n} {found[n]:.1f}% in {sec} s with {calls} LLM calls" for n, (sec, calls) in LOAD.items() if n in found)
    return svg(W, H, label, s)


def stats(c):
    W, H, col = 680, 96, 170
    s = []
    for i, (big, a, b) in enumerate(STATS):
        cx = i * col + 8
        s.append(f'<text x="{cx}" y="40" font-size="34" font-weight="700" '
                 f'fill="{c["crag"] if i == 0 else c["ink"]}">{big}</text>')
        s.append(f'<text x="{cx}" y="68" font-size="12" fill="{c["soft"]}">{a}</text>')
        s.append(f'<text x="{cx}" y="85" font-size="12" fill="{c["soft"]}">{b}</text>')
    return svg(W, H, "; ".join(f"{big} {a} {b}" for big, a, b in STATS), s)


for theme, c in THEMES.items():
    for name, draw in (("chart", bars), ("cost", cost), ("stats", stats)):
        open(os.path.join(OUT, f"{name}-{theme}.svg"), "w", encoding="utf-8").write(draw(c))
print("written")
