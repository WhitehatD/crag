"""The README's one chart, the same as crag.sh/benchmarks: after a break, how often the agent's
first reply already knew where you left off, for every memory in the blind replay of 72 days of
real coding sessions (bench/ab/results.json), with what each paid an AI model to remember.
Estimates (runs stopped early, or scored only in the earlier test) are drawn hollow.
Writes assets/results-{light,dark}.svg.
Run: python bench/chart.py"""
import json
import os

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "..", "assets")
FONT = "Inter, -apple-system, BlinkMacSystemFont, 'Segoe UI', Helvetica, Arial, sans-serif"

R = json.load(open(os.path.join(HERE, "ab", "results.json"), encoding="utf-8"))
NAMES = {"crag-used": "crag", "crag-auto": "crag, day one", "none": "no memory"}
COST = R["cost_to_read_history"]


def paid(sid):
    if sid == "claudemem-hooks":
        return "~$90"
    if sid == "Zep":
        return "$25-55"
    c = COST.get(sid) or {}
    return f"${c['usd_haiku']:.2f}" if c.get("llm_calls") else "$0"


rows = [(NAMES.get(s["id"], s["name"]), s["picked_up"] * 100, paid(s["id"]) if s["id"] != "none" else "", False)
        for s in R["runs"]["main"]["all"]["systems"] if s["id"] not in R["estimates"]]
rows += [(e["name"], e["picked_up"] * 100, paid(sid), True) for sid, e in R["estimates"].items()]
rows.sort(key=lambda r: (r[0] == "no memory", -r[1]))

THEMES = {
    "light": dict(ink="#0b0b0f", soft="#6b6b76", faint="#9a9aa4", bar="#e4e4e9", lo="#0e7490", hi="#22d3ee", note="#0e7490"),
    "dark": dict(ink="#f4f4f5", soft="#a1a1aa", faint="#71717a", bar="#27272a", lo="#0e7490", hi="#22d3ee", note="#67e8f9"),
}

W, LEFT, TOP, BAR, GAP = 760, 150, 8, 26, 10
SPAN = 470
H = TOP + len(rows) * (BAR + GAP) - GAP + 8
PEAK = max(r[1] for r in rows)

for theme, c in THEMES.items():
    label = ", ".join(f"{n} {v:.0f}%" for n, v, _, _ in rows)
    s = [f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {W} {H}" width="{W}" height="{H}" '
         f'font-family="{FONT}" role="img" aria-label="How often the agent knew where you left off: {label}">',
         f'<defs><linearGradient id="g" x1="0" x2="1"><stop offset="0" stop-color="{c["lo"]}"/>'
         f'<stop offset="1" stop-color="{c["hi"]}"/></linearGradient></defs>']
    for i, (name, v, cost, est) in enumerate(rows):
        y = TOP + i * (BAR + GAP)
        w = SPAN * v / PEAK
        me = name.startswith("crag")
        mid = y + BAR / 2 + 5
        s.append(f'<text x="{LEFT - 16}" y="{mid}" font-size="15" text-anchor="end" '
                 f'font-weight="{650 if me else 450}" fill="{c["ink"] if me else c["soft"]}">{name}</text>')
        if est:
            s.append(f'<rect x="{LEFT + 0.75}" y="{y + 0.75}" width="{w - 1.5:.1f}" height="{BAR - 1.5}" rx="6" '
                     f'fill="none" stroke="{c["faint"]}" stroke-dasharray="4 3"/>')
        else:
            s.append(f'<rect x="{LEFT}" y="{y}" width="{w:.1f}" height="{BAR}" rx="6" '
                     f'fill="{"url(#g)" if me else c["bar"]}"/>')
        x = LEFT + w + 12
        s.append(f'<text x="{x:.1f}" y="{mid}" font-size="15" font-weight="{700 if me else 500}" '
                 f'fill="{c["ink"] if me else c["soft"]}">{"~" if est else ""}{v:.0f}%</text>')
        s.append(f'<text x="{x + 50:.1f}" y="{mid}" font-size="12.5" '
                 f'fill="{c["note"] if me else c["faint"]}">{cost}</text>')
    s.append("</svg>")
    open(os.path.join(OUT, f"results-{theme}.svg"), "w", encoding="utf-8").write("\n".join(s))
print("written", [(n, round(v)) for n, v, _, _ in rows])
