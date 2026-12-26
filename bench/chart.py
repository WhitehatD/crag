"""The results picture and the score tables, drawn from the two files that hold every number:

  standard/results.json     crag's own scores, computed from the per-question grades
  standard/published.json   what other makers published, who answered, who graded, and where

It writes assets/results-{light,dark}.svg and the tables in standard/README.md.

  python bench/chart.py                       write them
  python bench/chart.py --site bench.ts       also compare every number with crag.sh's
                                              web/lib/bench.ts (crag-cloud), and exit 1 on a difference

The picture shows crag and the four in SHOWN, well known memories with a score on all three
tests. It is no ranking, and says so. Python 3.9 or newer, nothing to install."""
import argparse
import base64
import html
import json
import os
import re
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
STANDARD = os.path.join(HERE, "standard")
ASSETS = os.path.join(HERE, "..", "assets")
SHOWN = ["zep", "supermemory", "mem0", "hindsight"]  # beside crag, in the order of the first test

# The website's grounds and inks (crag-cloud, the shared system): one ink in strengths, one accent.
# The crab has the color it has in assets/logo.svg and assets/logo-dark.svg.
THEMES = {
    "light": dict(ground="#e5f1f5", ink="#032841", ink2="#2f5270", ink3="#51687a", rule="#b9cfd9", accent="#006a78", mark="#0891b2"),
    "dark": dict(ground="#032843", ink="#c4eafa", ink2="#92bfd8", ink3="#7ea4bc", rule="#2e526e", accent="#4bcbd9", mark="#22d3ee"),
}
CRAB = """
##..##....##..##
##..##....##..##
######....######
.####......####.
..##........##..
..############..
.##############.
###..######..###
###..######..###
################
.##############.
.##.##....##.##.""".split()


def read(name):
    with open(os.path.join(STANDARD, name), encoding="utf-8") as f:
        return json.load(f)


def load():
    """The tests, each with crag's row filled in from results.json."""
    results, published = read("results.json"), read("published.json")
    for t in published["tests"]:
        c = t["crag"]
        run, key = c["from"]
        small, small_key = c["with_haiku_from"]
        middle, middle_key = c["with_sonnet_from"]
        assert c["answered"] in results[run]["answerer"], f"{t['id']}: results.json names another answering model"
        c.update(id="crag", name="crag", score=results[run][key], with_haiku=results[small][small_key], with_sonnet=results[middle][middle_key], run="our run", source="./results.json")
        t["rows"] = sorted([c] + t["rows"], key=lambda r: -r["score"])  # sorted() keeps crag first among equals
    return published


def all_shown(tests, which):
    return ", ".join(shown(t, t["crag"][which]) for t in tests[:2]) + f" and {shown(tests[2], tests[2]['crag'][which])}"


def shown(t, v):
    return f"{v:.1f}" + ("%" if t["unit"] == "percent" else "")


def model(words):
    """Who answered, as short as a table cell: the model without its settings."""
    return (words or "not stated").split(",")[0]


# ---- the picture -----------------------------------------------------------------------------

W, PAD, FIRST, COL = 760, 32, 144, 184
HEAD, ROW = 172, 78


def picture(tests, theme, font):
    c = THEMES[theme]
    ids = ["crag"] + SHOWN
    rows = [[next(r for r in t["rows"] if r["id"] == i) for t in tests] for i in ids]
    foot = [
        "Scores are as published. On BEAM, OmniMemEval ran the other four. BEAM counts points, not percent.",
        "crag ran LoCoMo twice and got 96.2% and 95.8%. On BEAM it gets 75.3 with Claude Opus 5.6.",
        f"With Claude Sonnet 5.5 it gets {all_shown(tests, 'with_sonnet')}, with Claude Haiku 5.5 {all_shown(tests, 'with_haiku')}.",
        "This is not a ranking. LoCoMo and BEAM have higher published scores, bench/standard lists them.",
    ]
    high = HEAD + ROW * len(rows) + 30 + 20 * len(foot) + PAD - 14
    out = []

    def text(x, y, words, size=14, ink="ink3", weight=400, spacing=0):
        out.append(f'<text x="{x}" y="{y}" font-size="{size}" font-weight="{weight}" fill="{c[ink]}"'
                   + (f' letter-spacing="{spacing}"' if spacing else "") + f'>{html.escape(words, quote=False)}</text>')

    def rule(y):
        out.append(f'<rect x="{PAD}" y="{y}" width="{W - 2 * PAD}" height="1" fill="{c["rule"]}"/>')

    pixels = "".join(f"M{x} {y}h{len(run)}v1h-{len(run)}z" for y, line in enumerate(CRAB)
                     for run, x in ((m[0], m.start()) for m in re.finditer("#+", line)))
    out.append(f'<path transform="translate({PAD} {PAD}) scale(2)" fill="{c["mark"]}" shape-rendering="crispEdges" d="{pixels}"/>')
    text(PAD + 48, PAD + 21, "Three public tests of AI memory", 24, "ink", 500, -0.36)
    text(PAD + 48, PAD + 46, "crag beside four well known memory tools. Each test asks about long chats.", 14, "ink2")
    for k, t in enumerate(tests):
        x = PAD + FIRST + k * COL
        text(x, HEAD - 36, t["name"].replace("_S", ""), 16, "ink", 500)
        text(x, HEAD - 16, re.match(r"[\d,]+ questions", t["about"])[0])
    rule(HEAD)
    for n, row in enumerate(rows):
        y, us = HEAD + n * ROW, n == 0
        text(PAD, y + 29, row[0]["name"], 16, "accent" if us else "ink", 500)
        text(PAD, y + 48, "answered by", ink="accent" if us else "ink3")
        text(PAD, y + 65, "graded by", ink="accent" if us else "ink3")
        for k, (t, r) in enumerate(zip(tests, row)):
            x = PAD + FIRST + k * COL
            text(x, y + 29, shown(t, r["score"]), 20, "accent" if us else "ink", 500)
            text(x, y + 48, model(r["answered"]), ink="accent" if us else "ink3")
            text(x, y + 65, r["grader"] or "not stated", ink="accent" if us else "ink3")
        rule(y + ROW)
    for k, line in enumerate(foot):
        text(PAD, HEAD + ROW * len(rows) + 30 + 20 * k, line)

    label = ". ".join(f"{t['name']}, " + ", ".join(f"{r['name']} {shown(t, r['score'])}" for r in (row[k] for row in rows)) for k, t in enumerate(tests))
    return "\n".join([
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {W} {high}" width="{W}" height="{high}" role="img" aria-label="{html.escape(label)}">',
        "<!-- Written by bench/chart.py. Host Grotesk, SIL Open Font License, bench/host-grotesk.OFL.txt -->",
        f'<style>@font-face{{font-family:"Host Grotesk";font-weight:400 500;src:url(data:font/woff2;base64,{font}) format("woff2")}}'
        'text{font-family:"Host Grotesk","Segoe UI",system-ui,sans-serif}</style>',
        f'<rect width="{W}" height="{high}" fill="{c["ground"]}"/>', *out, "</svg>", ""]), label


# ---- the tables in standard/README.md --------------------------------------------------------

def larger(published):
    """The same contexts, answered by larger models (cc/README.md)."""
    with open(os.path.join(STANDARD, "cc", "results-opus.json"), encoding="utf-8") as f:
        ran = json.load(f)
    out = ["The same texts from crag, word for word, answered by larger models in Claude Code and graded by the same judges "
           f"({ran['written'][:10]}, [how](./cc/README.md)):", "",
           "| Test | Claude Opus 5.5 | Claude Opus 5.6 | Graded by |", "|---|---:|---:|---|"]
    names = {"locomo": "locomo", "lme": "longmemeval", "beam": "beam"}
    for t in published["tests"]:
        k = next(k for k, name in names.items() if t["id"].startswith(name))
        m = ran["tests"][k]["models"]
        out.append(f"| {t['name']} | " + " | ".join(shown(t, m[f"claude-opus-{v}"]["score"]) for v in ("5-5", "5-6")) + f" | {ran['tests'][k]['judge']} |")
    return out + [""]


def tables(published):
    out = ["| Test | crag | Answered by | With Claude Sonnet 5.5 | With Claude Haiku 5.5 | Graded by |", "|---|---:|---|---:|---:|---|"]
    for t in published["tests"]:
        c = t["crag"]
        out.append(f"| {t['name']} | **{shown(t, c['score'])}** | {c['answered']} | {shown(t, c['with_sonnet'])} | {shown(t, c['with_haiku'])} | {c['graded']} |")
    out += ["", "BEAM counts points, not percent. LongMemEval_S and BEAM 100K are crag 1.1.0, run on December 25, 2026 ([how](./cc/PLAN-1.1.0.md)). "
            "LoCoMo ran twice, with 96.2% on December 23 and 95.8% on 1.1.0, a difference within chance. On BEAM 100K crag 1.1.0 gets 75.3 with Claude Opus 5.6. "
            "The runs with Haiku and Sonnet are of December 2026, on crag's build of December 1.", ""]
    out += larger(published)
    out += ["## Beside the scores others publish", "",
            f"The highest published scores we found by {published['looked_at']}, and well known memories below them. "
            "There may be others. The link is where the score stands.", ""]
    for t in published["tests"]:
        out += [f"### {t['name']}", "", f"{t['about'][0].upper()}{t['about'][1:]}.", "",
                f"| Memory | {'Correct' if t['unit'] == 'percent' else 'Points'} | Answered by | Graded by | Whose run |", "|---|---:|---|---|---|"]
        for r in t["rows"]:
            b = "**" if r["id"] == "crag" else ""
            run = r.get("run") or "not stated"
            out.append(f"| {b}{r['name']}{b} | {b}{shown(t, r['score'])}{b} | {r['answered'] or 'not stated'} | {r['graded'] or 'not stated'} | "
                       + (f"[{run}]({r['source']})" if r.get("source") else run) + " |")
        for r in t["not_a_memory"]:
            what = r["what"].rstrip(".")
            out.append(f"| {r['name']}, no memory | {shown(t, r['score'])} | | | " + (f"[{what}]({r['source']})" if r.get("source") else what) + " |")
        also = [f"{r['name']} {shown(t, float(v)) if v.replace('.', '').isdigit() else v}, " + (f"[{what}]({where[0]})" if where else what)
                for r in t["rows"] for v, what, *where in r.get("also", [])]
        if also:
            out += ["", "The same memories in other hands or other settings. " + ". ".join(also) + "."]
        small = t["crag"]["with_haiku"]
        more = sum(r["score"] > small for r in t["rows"] if r["id"] != "crag")
        out += ["", f"With Claude Haiku 5.5 answering, crag has {shown(t, small)}, and {more} of the others in this table have more.", ""]
    return "\n".join(out)


def write(path, body):
    with open(path, "w", encoding="utf-8", newline="\n") as f:
        f.write(body)


# ---- the website's numbers --------------------------------------------------------------------

def compare(published, path):
    """Every row of web/lib/bench.ts beside ours. Prints and counts the differences."""
    with open(path, encoding="utf-8") as f:
        ts = f.read().replace("’", "'")
    wrong = 0

    def say(words):
        nonlocal wrong
        wrong += 1
        print("  " + words)

    for t in published["tests"]:
        a = ts.index(f"id: '{t['id']}'")
        site = {}
        for m in re.finditer(r"^\s*t\('([^']+)', '((?:[^'])+)', ([\d.]+), (.*)$", ts[a:ts.find("\n  },", a)], re.M):
            tip = dict(re.findall(r"\['((?:Answered|Graded) by)', '(.*?)'\](?=[,\]])", m[4]))
            site["crag" if m[2] == "crag" else m[1]] = (m[2], float(m[3]), tip)
        print(f"{t['name']}, {len(site)} rows on the site")
        for r in t["rows"] + t["not_a_memory"]:
            if r["id"] not in site:
                say(f"{r['name']} {shown(t, r['score'])} is not on the site ({r.get('source', '')})")
                continue
            name, score, tip = site.pop(r["id"])
            if score != r["score"]:
                say(f"{name} is {shown(t, score)} on the site and {shown(t, r['score'])} here ({r.get('source', '')})")
            for key, ours in (("Answered by", r.get("answered")), ("Graded by", r.get("graded"))):
                if "answered" in r and tip.get(key) != ours:
                    say(f"{name}, {key.lower()}: '{tip.get(key)}' on the site and '{ours}' here")
        for name, score, _ in site.values():
            say(f"{name} {shown(t, score)} is on the site and not here")
    return wrong


def main():
    sys.stdout.reconfigure(encoding="utf-8")
    ap = argparse.ArgumentParser()
    ap.add_argument("--site", metavar="BENCH_TS", help="crag-cloud's web/lib/bench.ts, to compare with")
    a = ap.parse_args()
    published = load()
    with open(os.path.join(HERE, "host-grotesk.woff2"), "rb") as f:
        font = base64.b64encode(f.read()).decode()
    for theme in THEMES:
        svg, label = picture(published["tests"], theme, font)
        write(os.path.join(ASSETS, f"results-{theme}.svg"), svg)
    print(label)
    readme = os.path.join(STANDARD, "README.md")
    with open(readme, encoding="utf-8") as f:
        body = f.read()
    start, end = "<!-- scores, written by bench/chart.py -->\n", "<!-- /scores -->"
    if start in body:
        head, rest = body.split(start)
        write(readme, head + start + "\n" + tables(published) + "\n" + end + rest.split(end)[1])
    if a.site and compare(published, a.site):
        sys.exit(1)


if __name__ == "__main__":
    main()
