"""The README chart, drawn from the measured numbers in bench/README.md.
Writes assets/chart-{light,dark}.svg. Run: python bench/charts.py"""
import os

OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "assets")
FONT = "Inter, -apple-system, BlinkMacSystemFont, 'Segoe UI', Helvetica, Arial, sans-serif"
THEMES = {
    "light": dict(ink="#0b0b0b", soft="#6b6a66", crag="#0891B2", other="#d9d8d2"),
    "dark": dict(ink="#f0efec", soft="#9a9993", crag="#22D3EE", other="#3a3a37"),
}
ROWS = [("crag", 41.3), ("ai-memory", 33.0), ("Vector search", 24.3), ("Zep", 22.6)]

W, LEFT, TOP, BAR, GAP = 640, 128, 64, 34, 16
H = TOP + len(ROWS) * (BAR + GAP) + 4
SPAN = W - LEFT - 70
PEAK = ROWS[0][1]

for theme, c in THEMES.items():
    s = [f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {W} {H}" width="{W}" height="{H}" '
         f'font-family="{FONT}" role="img" aria-label="Needed note among the 20 each memory returns: '
         f'crag 41.3%, ai-memory 33.0%, vector search 24.3%, Zep 22.6%">',
         f'<text x="0" y="22" font-size="17" font-weight="600" fill="{c["ink"]}">'
         f'The note your agent needs, found before it asks</text>',
         f'<text x="0" y="44" font-size="13" fill="{c["soft"]}">Among the 20 notes each memory returns · 233 real agent prompts</text>']
    for i, (name, v) in enumerate(ROWS):
        y = TOP + i * (BAR + GAP)
        w = SPAN * v / PEAK
        crag = name == "crag"
        fill, ink, wt = (c["crag"], c["ink"], 700) if crag else (c["other"], c["soft"], 500)
        s.append(f'<text x="{LEFT - 16}" y="{y + BAR / 2 + 5}" font-size="15" text-anchor="end" '
                 f'font-weight="{wt}" fill="{ink}">{name}</text>')
        s.append(f'<rect x="{LEFT}" y="{y}" width="{w:.1f}" height="{BAR}" rx="5" fill="{fill}"/>')
        s.append(f'<text x="{LEFT + w + 10:.1f}" y="{y + BAR / 2 + 5}" font-size="15" '
                 f'font-weight="{wt}" fill="{ink}">{v:.1f}%</text>')
    s.append("</svg>")
    open(os.path.join(OUT, f"chart-{theme}.svg"), "w", encoding="utf-8").write("\n".join(s))
print("written")
