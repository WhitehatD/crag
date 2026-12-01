"""The README's one chart: the blind test on 165 real coding sessions, each memory's mean
score from 1 to 5 (bench/ab), with what it paid a language model to load the notes.
Writes assets/results-{light,dark}.svg.
Run: python bench/chart.py"""
import os

OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "assets")
FONT = "Inter, -apple-system, BlinkMacSystemFont, 'Segoe UI', Helvetica, Arial, sans-serif"

ROWS = [("crag", 2.81, "no LLM"),
        ("agentmemory", 2.39, "no LLM"),
        ("ai-memory", 2.19, "no LLM"),
        ("Mem0", 2.07, "4,500 LLM calls"),
        ("no memory", 2.04, "")]

THEMES = {
    "light": dict(ink="#0b0b0f", soft="#6b6b76", faint="#9a9aa4", bar="#e4e4e9", lo="#0e7490", hi="#22d3ee", note="#0e7490"),
    "dark": dict(ink="#f4f4f5", soft="#a1a1aa", faint="#71717a", bar="#27272a", lo="#0e7490", hi="#22d3ee", note="#67e8f9"),
}

W, LEFT, TOP, BAR, GAP = 760, 150, 8, 30, 14
SPAN = 500
H = TOP + len(ROWS) * (BAR + GAP) - GAP + 8
PEAK = ROWS[0][1]

for theme, c in THEMES.items():
    s = [f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {W} {H}" width="{W}" height="{H}" '
         f'font-family="{FONT}" role="img" aria-label="Blind test, 165 real sessions, mean score of 5: '
         + ", ".join(f"{n} {v:.2f}" for n, v, _ in ROWS) + '">',
         f'<defs><linearGradient id="g" x1="0" x2="1"><stop offset="0" stop-color="{c["lo"]}"/>'
         f'<stop offset="1" stop-color="{c["hi"]}"/></linearGradient></defs>']
    for i, (name, v, cost) in enumerate(ROWS):
        y = TOP + i * (BAR + GAP)
        w = SPAN * (v - 1) / 4  # the scale runs 1 to 5
        me = name == "crag"
        mid = y + BAR / 2 + 5
        s.append(f'<text x="{LEFT - 16}" y="{mid}" font-size="15" text-anchor="end" '
                 f'font-weight="{650 if me else 450}" fill="{c["ink"] if me else c["soft"]}">{name}</text>')
        s.append(f'<rect x="{LEFT}" y="{y}" width="{w:.1f}" height="{BAR}" rx="6" '
                 f'fill="{"url(#g)" if me else c["bar"]}"/>')
        x = LEFT + w + 12
        s.append(f'<text x="{x:.1f}" y="{mid}" font-size="15" font-weight="{700 if me else 500}" '
                 f'fill="{c["ink"] if me else c["soft"]}">{v:.2f}</text>')
        s.append(f'<text x="{x + 48:.1f}" y="{mid}" font-size="12.5" '
                 f'fill="{c["note"] if me else c["faint"]}">{cost}</text>')
    s.append("</svg>")
    open(os.path.join(OUT, f"results-{theme}.svg"), "w", encoding="utf-8").write("\n".join(s))
print("written")
