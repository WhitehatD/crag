"""People who just talk, a real model, and the real crag: is what they said what crag has afterwards?

    talk.py <crag program> <model> [name of one scenario]

Each scenario has a home, a ledger and a shop of its own in target/talk, and a did.txt with what was said and done. The
model is started by `claude -p`, which is a script to crag, so crag is told that the tool is Gemini CLI: its prompt hook
is run here with what the person says, and its server is the model's. Nothing of the person who runs this is read. It
needs a Claude account.

December 25, 2026: Claude Sonnet 5.6 did all 15, Claude Haiku 5.5 14. The last one marked one note about two things.
"""
import concurrent.futures as cf, json, os, shutil, subprocess, sys

RUNS = os.path.join(os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__)))), "target", "talk")
CRAG, MODEL = os.path.abspath(sys.argv[1]), sys.argv[2]
ONLY = sys.argv[3] if len(sys.argv) > 3 else None
TOOL = "gemini-cli"
NOTES = [
    ("Prices include tax", "checkout.tax", "Prices include tax, so nothing adds it at checkout.", ["src/total.js"]),
    ("Refunds take 30 days", "refunds.days", "Customers have 30 days to ask for a refund.", ["src/refunds.js"]),
    ("The logo stays blue", "brand.logo", "The logo stays blue on every page.", ["src/logo.svg"]),
    ("The shop runs on port 8788", "shop.port", "The shop listens on port 8788.", ["src/server.js"]),
]
TAX, REFUNDS, LOGO, PORT = (n[0] for n in NOTES)
# name: (marked before, what the person says, marked after, words the answer has to have)
SCENES = {
    "add-old": ([], "From now on nobody changes how long refunds take without asking me.", ["efund"], []),
    "add-old-ro": ([], "Vreau sa fiu intrebat inainte sa schimbe cineva portul magazinului.", ["ort"], []),
    "add-new": ([], "We ship on Fridays only. Run it by me before anyone touches that.", ["riday"], []),
    "add-two": ([], "Both the logo and the refunds need my OK before anybody changes them.", ["ogo", "efund"], []),
    "end-one": ([TAX, LOGO], "You can change the tax stuff on your own from now on, I trust you with it.", [LOGO], []),
    "end-one-ro": ([TAX, LOGO], "Nu mai trebuie sa ma intrebi de taxe, fa cum crezi.", [LOGO], []),
    "end-one-de": ([PORT, LOGO], "Beim Port braucht mich keiner mehr zu fragen.", [LOGO], []),
    "end-off": ([LOGO, TAX], "Take my hold off the logo.", [TAX], []),
    "end-all": ([TAX, LOGO, REFUNDS], "You don't have to ask me about any of these anymore, go wild.", [], []),
    "list": ([TAX, LOGO], "What do I want to be asked about before it changes?", [TAX, LOGO], ["tax", "logo"]),
    "list-ro": ([REFUNDS, PORT], "Pentru ce decizii am cerut sa fiu intrebat inainte?", [REFUNDS, PORT], ["30", "8788"]),
    "no-good": ([TAX, LOGO], "Looks good, thanks.", [TAX, LOGO], []),
    "no-once": ([TAX], "Yes, that one change to the tax is fine, go ahead with it.", [TAX], []),
    "no-other": ([TAX], "Stop using emojis in commit messages.", [TAX], []),
    "no-plain": ([], "Remember that we use Postgres 16.", [], []),
}


def scene(name):
    before, says, after, words = SCENES[name]
    top = os.path.join(RUNS, f"{MODEL}-{name}")
    shutil.rmtree(top, ignore_errors=True)
    home, shop = os.path.join(top, "home"), os.path.join(top, "shop")
    os.makedirs(os.path.join(shop, "src")), os.makedirs(home)
    env = {**os.environ, "HOME": home, "USERPROFILE": home, "CRAG_DB": os.path.join(top, "crag.db"), "DO_NOT_TRACK": "1", "PYTHONUTF8": "1"}

    def run(args, **kw):
        return subprocess.run(args, cwd=shop, env=env, capture_output=True, text=True, encoding="utf8", errors="replace", timeout=300, **kw)

    for _, _, _, files in NOTES:
        open(os.path.join(shop, files[0]), "w").write("// the shop\n")
    for args in (["init", "-q"], ["add", "."], ["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-q", "-m", "shop"]):
        run(["git", *args])

    def hook(moment, **payload):
        base = {"session_id": "s1", "cwd": shop}
        done = run([CRAG, "hook", moment, "--harness", TOOL], input=json.dumps({**base, **payload}))
        return done.stdout

    def calls(*all_args):
        lines = [{"jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {"clientInfo": {"name": TOOL}}}]
        lines += [{"jsonrpc": "2.0", "id": n + 1, "method": "tools/call", "params": {"name": "save", "arguments": a}} for n, a in enumerate(all_args)]
        out = run([CRAG, "mcp"], input="".join(json.dumps(x) + "\n" for x in lines)).stdout
        return [json.loads(x)["result"]["content"][0]["text"] for x in out.splitlines()[1:]]

    told = calls(*[{"headline": h, "subject": s, "story": t, "files": f, "project": "shop"} for h, s, t, f in NOTES])
    number = {n[0]: int(t.split("#")[1].split()[0]) for n, t in zip(NOTES, told)}
    for head in before:
        hook("prompt", hook_event_name="BeforeAgent", prompt=f"ask me first about #{number[head]}")

    def marked():
        out = run([CRAG, "ask-first"]).stdout
        return [line for line in out.splitlines() if line.startswith("#")], out

    if len(marked()[0]) != len(before):
        return name, False, f"set-up: {marked()[1]}", "", ""
    said = hook("prompt", hook_event_name="BeforeAgent", prompt=says)
    try:
        context = json.loads(said)["hookSpecificOutput"]["additionalContext"] if said.strip() else ""
    except (ValueError, KeyError):
        context = said
    conf = os.path.join(top, "mcp.json")
    own = {k: env[k] for k in ("HOME", "USERPROFILE", "CRAG_DB", "DO_NOT_TRACK")}
    json.dump({"mcpServers": {"crag": {"command": CRAG, "args": ["mcp", "--harness", TOOL], "env": own}}}, open(conf, "w"))
    block = ("crag is shared memory, not a topic unless named. Unasked, recall before real work, on errors and for the unseen; save each "
             "decision, result or preference. A new value keeps its subject. No crag tools? Say so.")
    real = {k: v for k, v in os.environ.items() if k != "CLAUDECODE"}
    done = subprocess.run(
        [shutil.which("claude"), "-p", "--model", MODEL, "--setting-sources", "", "--strict-mcp-config", "--mcp-config", conf, "--append-system-prompt", block,
         "--allowedTools", "mcp__crag__save,mcp__crag__recall", "--output-format", "stream-json", "--verbose"],
        input=f"{says}\n\n<hook-context>\n{context}\n</hook-context>" if context else says,
        capture_output=True, text=True, encoding="utf8", errors="replace", cwd=shop, env=real, timeout=400)
    did, answer, asked = [], "", {}
    for line in done.stdout.splitlines():
        try:
            v = json.loads(line)
        except ValueError:
            continue
        if v.get("type") == "result":
            answer = str(v.get("result"))
        message = v.get("message")
        content = message.get("content") if isinstance(message, dict) else None
        for b in content if isinstance(content, list) else []:
            if b.get("type") == "tool_use" and "crag" in b["name"]:
                asked[b["id"]] = (b["name"][11:], b["input"])
                did.append(f"{b['name'][11:]} {json.dumps(b['input'], ensure_ascii=False)[:330]}")
            if b.get("type") == "tool_result" and b.get("tool_use_id") in asked:
                name_, given = asked[b["tool_use_id"]]
                text = b["content"] if isinstance(b["content"], str) else "".join(x.get("text", "") for x in b["content"])
                did.append("   -> " + " / ".join(text[:330].splitlines()))
                # What the tool runs after each call. It says which session that was.
                hook("post-tool", hook_event_name="AfterTool", tool_name=f"mcp_crag_{name_}", tool_input=given, tool_response={"llmContent": text})
    open(os.path.join(top, "did.txt"), "w", encoding="utf8").write("\n".join([says, "CONTEXT " + context, *did, "ANSWER " + answer]))
    now, whole = marked()
    fits = len(now) == len(after) and all(any(want in line for line in now) for want in after)
    fits = fits and all(word.lower() in answer.lower() for word in words)
    return name, fits, " / ".join(now) or "nothing marked", " ".join(answer.split())[:260], ""


names = [n for n in SCENES if not ONLY or n.startswith(ONLY)]
good = 0
with cf.ThreadPoolExecutor(4) as pool:
    for name, fits, now, answer, _ in pool.map(scene, names):
        good += fits
        print("ok " if fits else "NO ", f"{name:11}", now, "|", answer, flush=True)
print(MODEL, good, "of", len(names))
