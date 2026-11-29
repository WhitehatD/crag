"""The README cards: one design system (crag.sh's own type and colours), written as HTML into
bench/cards/out/ and rendered to assets/*.png at 2x by render.mjs. Every number here is measured
in bench/README.md. Run: python bench/cards/cards.py && node bench/cards/render.mjs"""
import os

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "out")
MARK = open(os.path.join(HERE, "..", "..", "assets", "logo-mark-dark.svg"), encoding="utf-8").read()
MARK = MARK[MARK.index("<svg"):].replace('width="288" height="224"', 'width="40" height="31"')

# Needed note among the 20 each memory returns, 233 real agent prompts.
DEPTH = [("crag", 41.3), ("ai-memory", 33.0), ("Vector search", 24.3), ("Zep", 22.6), ("Mem0", 21.5)]
# name, top 20, top 3, LLM calls to load 4,543 notes, time to load, notes sent to a model provider
TABLE = [("crag", "41.3%", "23.2%", "0", "2 min", "No"),
         ("ai-memory", "33.0%", "17.6%", "0", "29 s", "No"),
         ("Mem0", "21.5%", "12–18.5%", "~4,500", "~1 h", "Every note"),
         ("Zep", "22.6%", "8.2%", "~27,000", "~6 h", "Every note")]

CSS = """
@import url('https://fonts.googleapis.com/css2?family=Inter:wght@400;500;600;700&family=JetBrains+Mono:wght@400;500&display=block');
* { box-sizing: border-box; margin: 0; padding: 0; }
html, body { background: transparent; }
body { font-family: Inter, sans-serif; color: #fafafa; -webkit-font-smoothing: antialiased;
       font-feature-settings: 'tnum' 1, 'cv11' 1; padding: 0; }
.card { width: 1200px; background: #0a0a0a; border: 1px solid #26262a; border-radius: 20px;
        padding: 56px 64px 40px; position: relative; overflow: hidden; }
.glow { position: absolute; inset: 0; pointer-events: none;
        background: radial-gradient(600px 320px at 92% -10%, rgba(34,211,238,.13), transparent 70%); }
.kicker { font-family: 'JetBrains Mono', monospace; font-size: 13px; letter-spacing: .12em;
          text-transform: uppercase; color: #22d3ee; margin-bottom: 14px; }
h2 { font-size: 34px; font-weight: 650; letter-spacing: -.025em; line-height: 1.15; }
.sub { font-size: 17px; color: #a1a1aa; line-height: 1.55; margin-top: 12px; max-width: 900px; }
.foot { display: flex; justify-content: space-between; margin-top: 40px; padding-top: 18px;
        border-top: 1px solid #1d1d20; font-family: 'JetBrains Mono', monospace; font-size: 12.5px;
        color: #71717a; }
.mono { font-family: 'JetBrains Mono', monospace; }
.cyan { color: #22d3ee; }
"""


def page(name, body):
    os.makedirs(OUT, exist_ok=True)
    html = f'<!doctype html><html><head><meta charset="utf-8"><style>{CSS}</style></head><body>{body}</body></html>'
    open(os.path.join(OUT, f"{name}.html"), "w", encoding="utf-8").write(html)


def foot(left):
    return f'<div class="foot"><span>{left}</span><span>crag.sh</span></div>'


def banner():
    stats = [("2 in 5", "real prompts arrive with the note", "the agent goes on to need"),
             ("0", "LLM calls to remember.", "Zep made 27,000."),
             ("180×", "faster to load than Zep:", "2 minutes against 6 hours"),
             ("6", "agents share one memory,", "Claude Code to Cursor")]
    cols = "".join(
        f'<div><div style="font-size:40px;font-weight:700;letter-spacing:-.03em;{"color:#22d3ee" if i == 0 else ""}">{big}</div>'
        f'<div style="font-size:14.5px;color:#a1a1aa;line-height:1.5;margin-top:6px">{a}<br>{b}</div></div>'
        for i, (big, a, b) in enumerate(stats))
    page("banner", f'''<div class="card" style="padding:52px 64px 48px">
  <div class="glow" style="background:radial-gradient(720px 420px at 88% -20%, rgba(34,211,238,.16), transparent 70%)"></div>
  <div style="display:flex;align-items:center;justify-content:space-between">
    <div style="display:flex;align-items:center;gap:14px">{MARK}
      <span style="font-size:26px;font-weight:650;letter-spacing:-.02em">crag</span></div>
    <span class="mono" style="font-size:13px;color:#71717a">one memory for every AI agent</span>
  </div>
  <div style="font-size:68px;font-weight:700;letter-spacing:-.04em;line-height:1.04;margin-top:64px">
    Your AI agents forget.<br><span class="cyan">crag doesn't.</span></div>
  <div class="sub" style="font-size:20px;margin-top:22px;max-width:820px">
    One memory for Claude Code, Codex, Gemini CLI, Copilot, Cursor and Grok. It hands your agent
    what it needs before it asks, and finds more than any memory we measured, with no LLM inside.</div>
  <div style="display:grid;grid-template-columns:repeat(4,1fr);gap:24px;margin-top:56px;padding-top:30px;border-top:1px solid #1d1d20">{cols}</div>
</div>''')


def results():
    peak = DEPTH[0][1]
    rows = "".join(f'''<div style="display:grid;grid-template-columns:170px 1fr;align-items:center;gap:20px;margin-top:16px">
  <div style="text-align:right;font-size:17px;font-weight:{650 if n == "crag" else 500};color:{"#fafafa" if n == "crag" else "#a1a1aa"}">{n}</div>
  <div style="display:flex;align-items:center;gap:14px">
    <div style="height:44px;width:{v / peak * 800:.0f}px;border-radius:8px;background:{"linear-gradient(90deg,#0e7490,#22d3ee)" if n == "crag" else "#232326"};{"box-shadow:0 0 32px rgba(34,211,238,.25)" if n == "crag" else ""}"></div>
    <div style="font-size:19px;font-weight:{700 if n == "crag" else 500};color:{"#fafafa" if n == "crag" else "#a1a1aa"}">{v:.1f}%</div>
  </div></div>''' for n, v in DEPTH)
    page("results", f'''<div class="card"><div class="glow"></div>
  <div class="kicker">Benchmark · 233 real agent prompts</div>
  <h2>Finds the note your agent needs</h2>
  <div class="sub">Each prompt replayed against the memory as it stood just before it. Was the note the
    agent went on to need among the 20 the memory returned?</div>
  <div style="margin-top:34px">{rows}</div>
  {foot("same notes · same prompts · same embedding model · scripts in bench/")}
</div>''')


def compare():
    head = ["", "Found, top 20", "Found, top 3", "LLM calls to load", "Time to load", "Notes sent to a model"]
    th = "".join(f'<th style="text-align:{"left" if i == 0 else "right"};font-weight:500;font-size:13px;'
                 f'color:#71717a;padding:0 0 14px">{h}</th>' for i, h in enumerate(head))
    trs = ""
    for row in TABLE:
        me = row[0] == "crag"
        tds = "".join(
            f'<td style="text-align:{"left" if i == 0 else "right"};padding:17px {"0 17px 18px" if i == 0 else "0"};'
            f'font-size:{17 if i == 0 else 16.5}px;font-weight:{650 if me else (500 if i == 0 else 400)};'
            f'color:{"#22d3ee" if me and i in (1, 2) else ("#fafafa" if me or i == 0 else "#a1a1aa")}">{c}</td>'
            for i, c in enumerate(row))
        style = ("background:rgba(34,211,238,.06);box-shadow:inset 3px 0 0 #22d3ee" if me
                 else "border-top:1px solid #1d1d20")
        trs += f'<tr style="{style}">{tds}</tr>'
    page("compare", f'''<div class="card"><div class="glow"></div>
  <div class="kicker">Same 4,543 notes · same 233 prompts</div>
  <h2>More found, nothing spent</h2>
  <div class="sub">The memories that put a model in charge pay for it on every note, send every note
    to a provider, and still find less.</div>
  <table style="width:100%;border-collapse:collapse;margin-top:36px;font-variant-numeric:tabular-nums">
    <thead><tr>{th}</tr></thead><tbody>{trs}</tbody></table>
  {foot("Mem0 and Zep with Haiku 5.5 · Mem0 top 3 over two ingests, its model extracts differently each time")}
</div>''')


def how():
    steps = [("01", "The agent names it",
              "Saving a note, the agent you already run says what it is about. crag decides nothing from your words.",
              '<span style="color:#71717a">save(</span>subject: <span class="cyan">"deploy.port"</span>,<br>'
              '&nbsp;&nbsp;headline: <span class="cyan">"API moves to 8443"</span><span style="color:#71717a">)</span>'),
             ("02", "The newest one wins",
              "A new note on a subject is its current value. The old one stays underneath. Nothing is deleted.",
              '<span class="cyan">deploy.port</span>&nbsp;&nbsp;API moves to 8443<br>'
              '<span style="color:#71717a">&nbsp;└ earlier: API on 8080</span>'),
             ("03", "It arrives unasked",
              "With your next prompt, in any agent, crag hands over what you are working on before it asks.",
              '<span style="color:#71717a">&lt;crag-memory&gt;</span><br>'
              '#6012 <span class="cyan">deploy.port</span>: API moves…')]
    cols = "".join(f'''<div style="background:#111113;border:1px solid #1d1d20;border-radius:14px;padding:26px 26px 24px">
  <div class="mono cyan" style="font-size:13px">{n}</div>
  <div style="font-size:20px;font-weight:650;letter-spacing:-.015em;margin-top:12px">{t}</div>
  <div style="font-size:15px;color:#a1a1aa;line-height:1.55;margin-top:8px;min-height:70px">{d}</div>
  <div class="mono" style="font-size:12.5px;line-height:1.7;margin-top:18px;padding:14px 16px;background:#0a0a0a;border:1px solid #1d1d20;border-radius:10px;color:#e4e4e7">{code}</div>
</div>''' for n, t, d, code in steps)
    page("how", f'''<div class="card"><div class="glow"></div>
  <div class="kicker">The design</div>
  <h2>No second model deciding what you meant</h2>
  <div style="display:grid;grid-template-columns:repeat(3,1fr);gap:18px;margin-top:34px">{cols}</div>
  {foot("one binary · one SQLite file · on your machine")}
</div>''')


def works():
    agents = [("Claude Code", True, True), ("Codex", True, True), ("Gemini CLI", True, True),
              ("GitHub Copilot", False, True), ("Grok Build", False, True), ("Cursor", False, False)]
    tick = '<span class="cyan" style="font-size:18px">●</span>'
    dash = '<span style="color:#3f3f46;font-size:18px">○</span>'
    cells = "".join(f'''<div style="background:#111113;border:1px solid #1d1d20;border-radius:14px;padding:22px 24px">
  <div style="font-size:19px;font-weight:650;letter-spacing:-.015em">{n}</div>
  <div style="display:grid;grid-template-columns:auto 1fr;gap:8px 12px;margin-top:16px;font-size:14.5px;color:#a1a1aa;align-items:center">
    {tick if p else dash}<span>notes with every prompt</span>
    {tick if f else dash}<span>notes when a file is opened</span>
    {tick}<span>save and recall</span></div></div>''' for n, p, f in agents)
    page("works", f'''<div class="card"><div class="glow"></div>
  <div class="kicker">Works with</div>
  <h2>One memory, every agent</h2>
  <div class="sub">What you settled in Claude Code on Monday, Codex knows on Tuesday. Code, research,
    a job search, a landlord dispute: whatever you work on with an agent.</div>
  <div style="display:grid;grid-template-columns:repeat(3,1fr);gap:16px;margin-top:34px">{cells}</div>
  {foot("any MCP client gets save and recall")}
</div>''')


for make in (banner, results, compare, how, works):
    make()
print("written", OUT)
