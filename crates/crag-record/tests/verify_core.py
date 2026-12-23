"""Checks a crag core export. Needs Python 3.11 and the `cryptography` package."""
import hashlib, json, re, sys
from base64 import urlsafe_b64decode, urlsafe_b64encode
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PublicKey

KINDS = ["genesis", "writer", "writer_removed", "note", "relation", "deletion", "identity", "ask"]
MAY_LOSE_WORDS = {"note", "identity", "ask", "unknown"}
P = 2**255 - 19
SMALL = {0, 1, P - 1} | {int.from_bytes(bytes.fromhex(h), "little") for h in (
    "c7176a703d4dd84fba3c0b760d10670f2a2053fa2c39ccc64ec7fd7792ac037a",
    "26e8958fc2b227b045c3f489f2ef98f0d5dfac05d3c63339b13802886d53fc05")}

def message(purpose, *parts):
    name = f"crag-record/{purpose}/v2".encode()
    return b"crag\0" + bytes([len(name)]) + name + b"".join(len(p).to_bytes(8, "big") + p for p in parts)

def sha(purpose, *parts): return hashlib.sha256(message(purpose, *parts)).digest()
def raw(text): return urlsafe_b64decode(text + "=" * (-len(text) % 4))
def base64(data): return urlsafe_b64encode(data).rstrip(b"=").decode()
def canonical(v): return json.dumps(v, sort_keys=True, separators=(",", ":"), ensure_ascii=False)
def need(ok, why):
    if not ok: raise ValueError(why)
def sound(point): return (y := int.from_bytes(point, "little") & (2**255 - 1)) < P and y not in SMALL

# --- What a value may be (5.3), and what each payload holds (5.4)

def value(v, depth=0):
    if type(v) is list: return depth < 4 and all(value(x, depth + 1) for x in v)
    return type(v) is str or type(v) is int and 0 <= v < 2**53

def text(v, _): return type(v) is str
def number(v, _): return type(v) is int
def one_of(*words): return lambda v, _: v in words
def hex64(v, _): return type(v) is str and re.fullmatch("[0-9a-f]{64}", v) is not None
def texts(v, *sizes): return type(v) is list and len(v) in sizes and all(type(x) is str for x in v)
def links(v, _): return type(v) is list and v != [] and all(texts(x, 2, 5) for x in v)
def authors(v, _): return type(v) is list and v != [] and all(texts(x, 2) for x in v)
def files(v, _): return type(v) is list and v != [] and all(
    texts(x, 3) and re.fullmatch("([0-9a-f]{64})?", x[1]) and re.fullmatch("([0-9a-f]{40}|[0-9a-f]{64})?", x[2]) for x in v)
def refs(v, e): return (type(v) is list and v != [] and all(
    type(x) is list and len(x) == 2 and type(x[0]) is str and type(x[1]) is int and x[1] < len(e["parents"]) for x in v)
    and len({x[1] for x in v}) == len(v))

RELS = one_of("replaces", "builds_on", "see", "unrelated")
# For each kind: the keys it must have, the keys it may have, and whether any other is refused.
FORM = {
    "genesis": (dict(name=text, label=text), {}, True),
    "writer": (dict(key=hex64, how=one_of("added", "continues")), dict(role=one_of("owner", "writer"), label=text), True),
    "writer_removed": (dict(seat=hex64, epoch=lambda v, _: type(v) is int and v < 2**32), {}, True),
    "note": (dict(story=text, type=text), dict(headline=text, subject=text, project=text, tags=text, chain=links,
             files=files, refs=refs, entered=one_of("migration", "late", "moved"), saved_at=number, written_by=authors), False),
    "relation": (dict(rel=RELS), {}, False),
    "deletion": ({}, {}, False),
    "identity": (dict(chain=links), {}, False),
    "ask": (dict(ask=one_of("first", "none"), how=text), dict(project=text, files=files, chain=links), False),
}

def own_links(e):
    """What an identity says that nobody else vouches for."""
    chain = (e["says"] or {}).get("chain", []) if e["kind"] == "identity" and not e["why"] else []
    return [link for link in chain if len(link) == 2]

def understood(e):
    says, (must, may, strict) = e["says"], FORM[e["kind"]]
    if not must.keys() <= says.keys() or strict and says.keys() - must.keys() - may.keys(): return False
    if not all(ok(says[k], e) for k, ok in (must | may).items() if k in says): return False
    if e["kind"] == "writer": return ({"role", "label"} <= says.keys()) if says["how"] == "added" else len(says) == 2
    return ("entered" in says or "saved_at" not in says) and ("written_by" not in says or says.get("entered") == "moved")

# --- One entry alone (6.1). Whatever fails here is refused, and the file with it.

def read(line, core):
    try: line = line.decode(); v = json.loads(line)
    except ValueError: raise ValueError("the line is not canonical")
    need(type(v) is dict and set(v) in ({"h", "s"}, {"b", "h", "p", "s"}), "not an entry")
    need(all(type(v[k]) is str for k in v if k != "p"), "not an entry")
    h, signature = raw(v["h"]), raw(v["s"])
    need(canonical(v | {k: base64(raw(v[k])) for k in v if k != "p"}) == line, "the line is not canonical")
    need(len(h) >= 148 and h[0] == 2 and len(h) == 148 + 32 * h[146] and len(signature) == 64, "not a version 2 header")
    e = dict(kind=KINDS[h[1]] if h[1] < len(KINDS) else "unknown", core=h[2:34], writer=h[34:66],
             seq=int.from_bytes(h[66:70], "big"), height=int.from_bytes(h[70:74], "big"), prev=h[82:114], behind=h[147],
             parents=[h[148 + 32 * i:180 + 32 * i] for i in range(h[146])], id=sha("entry", h), says=None, why=None, seat=None)
    e["place"] = (e["height"], e["id"])
    need(int.from_bytes(h[74:82], "big") < 2**53, "its time is out of range")
    need(sound(e["writer"]) and sound(signature[:32]), "the signature does not verify")
    try: Ed25519PublicKey.from_public_bytes(e["writer"]).verify(signature, message("signature", e["id"]))
    except Exception: raise ValueError("the signature does not verify")
    need(e["id"] == core and not any(e["core"]) if e["kind"] == "genesis" else e["core"] == core, "an entry of another core")
    need((e["kind"] == "genesis") == (e["height"] == 0), "its height is not one its kind has")
    need("p" in v or e["kind"] in MAY_LOSE_WORDS, "its words are missing")
    if "p" in v:
        words = canonical(v["p"]).encode()
        need(type(v["p"]) is dict and all(re.fullmatch("[a-z0-9_]{1,32}", k) and value(x) for k, x in v["p"].items()), "the line is not canonical")
        need(len(words) <= (2**20 if e["kind"] in MAY_LOSE_WORDS else 4096), "its words are too long")
        need(len(raw(v["b"])) == 32 and sha("payload", raw(v["b"]), words) == h[114:146], "the words are not the ones signed")
        e["says"] = v["p"]
    return e

# --- Which note stands over which (7.1)

def split(e):
    """The notes `e` was written over, and the one it is behind."""
    if e["kind"] != "note" or not 0 < e["behind"] <= len(e["parents"]): return e["parents"], None
    return [i for n, i in enumerate(e["parents"], 1) if n != e["behind"]], e["parents"][e["behind"] - 1]

def stands_over(sources, note, seen):
    """Whether a note of `sources`, other than `note`, leads down to `note`."""
    found, todo = set(), [i for s in sources for i in split(seen[s])[0]]
    while todo:
        if (i := todo.pop()) not in found: found.add(i); todo += split(seen[i])[0]
    at = note
    while at is not None:
        if at in found or at != note and at in sources: return True
        at = split(seen[at])[1]
    return False

# --- One entry with the entries it links to (6.1, rules 1 and 3 to 7)

def judge(e, seen):
    if e["kind"] == "genesis":
        need(not any(e["prev"]) and not e["seq"] + e["height"] + e["behind"] + len(e["parents"]), "not a first entry")
        e.update(role="owner", seat=e["place"])
    else:
        prev, parents = seen[e["prev"]], [seen[i] for i in e["parents"]]
        need(all(x["seat"] for x in [prev, *parents]), "links to an entry whose key was not let in")
        need(e["height"] == 1 + max(x["height"] for x in [prev, *parents]), "wrong height")
        if e["kind"] == "note" and e["behind"]:
            over, above = split(e)
            need(above and len(over) < 2 and all(x["kind"] == "note" for x in parents)
                 and all(stands_over([above], i, seen) for i in over), "not a place behind another note")
        if e["seq"] == 0:
            need(prev["kind"] == "writer" and not prev["why"] and prev["says"]["key"] == e["writer"].hex(), "nobody let this key in")
            new = prev["says"]["how"] == "added"
            e.update(role=prev["says"]["role"] if new else prev["role"], seat=prev["place"] if new else prev["seat"])
        else:
            need(prev["writer"] == e["writer"] and prev["seq"] == e["seq"] - 1, "not its writer's next entry")
            need(prev["kind"] != "writer" or prev["why"] or prev["says"]["how"] == "added", "its key had been handed over")
            e.update(role=prev["role"], seat=prev["seat"])
    need(e["kind"] != "unknown", "a kind this program does not know")
    ids, kinds = e["parents"], [seen[i]["kind"] for i in e["parents"]]
    form = {"note": ids == sorted(set(ids)) and set(kinds) <= {"note"},
            "relation": kinds in (["note", "note"], ["note", "note", "relation"]) and ids[0] != ids[1]
                        and all(seen[i]["parents"][:2] == ids[:2] for i in ids[2:]),
            "deletion": kinds in (["note"], ["identity"]),
            "ask": kinds in (["note"], ["note", "ask"]) and all(seen[i]["parents"][:1] == ids[:1] for i in ids[1:]),
            "writer_removed": ids != [] and ids == sorted(set(ids))}.get(e["kind"], not ids)
    need(form and (e["kind"] == "note" or not e["behind"]), "its links are not in the known form")
    need(e["says"] is None or understood(e), "its words are not in the known form")
    if e["kind"] == "writer":
        need(e["says"]["how"] == "continues" or e["role"] == "owner", "may not let a key in")
    if e["kind"] == "writer_removed":
        seat, shown = bytes.fromhex(e["says"]["seat"]), []
        for x in (seen[i] for i in ids):
            made = x["id"] == seat and x["kind"] == "writer" and not x["why"] and x["says"]["how"] == "added"
            need(made or x["seat"][1] == seat, "a removal that links to another seat")
            shown.append((x["says"]["role"], x["place"]) if made else (x["role"], x["seat"]))
        need(e["role"] == "owner" and all(role == "writer" or e["seat"] < rank for role, rank in shown), "may not remove this seat")
    if e["kind"] == "deletion":
        need(not any(kind in ("device", "out") for i in ids for kind, _ in own_links(seen[i])), "may not erase whose a computer is")

# --- A whole file

def verify(path):
    head, *lines = open(path, "rb").read().split(b"\n")
    try:
        core = bytes.fromhex(json.loads(head)["core"])
        need(lines and len(core) == 32 and head == canonical({"core": core.hex(), "crag_core": 2}).encode(), "another first line")
    except Exception: sys.exit("line 1: not a crag core, format 2. Nothing was read.")
    rest = lines.pop()  # what follows the end of the last line: nothing, unless the file was cut
    seen, above, last = {}, {}, (-1, b"")
    for number, line in enumerate(lines, 2):
        try:
            e = read(line, core)
            need(seen or e["id"] == core, "the first entry of the core is missing")
            need(last < e["place"], "the lines are not in order")
        except Exception as why: sys.exit(f"line {number}: {why}. Nothing was read.")
        last = e["place"]; seen[e["id"]] = e
        for i in {e["prev"], *e["parents"]} if e["kind"] != "genesis" else (): above.setdefault(i, []).append(e)

    if rest: sys.exit(f"line {len(lines) + 2}: the file ends in the middle of it. Nothing was read.")
    if not seen: sys.exit("line 2: the first entry of the core is missing. Nothing was read.")

    # Judge each entry once everything it links to is judged. What is never reached waits.
    left = {e["id"]: len({e["prev"], *e["parents"]}) if e["kind"] != "genesis" else 0 for e in seen.values()}
    ready, judged = [e for e in seen.values() if not left[e["id"]]], []
    while ready:
        e = ready.pop(); judged.append(e)
        try: judge(e, seen)
        except ValueError as why: e["why"] = str(why)
        for x in above.get(e["id"], []):
            left[x["id"]] -= 1
            if not left[x["id"]]: ready.append(x)
    for e in seen.values():
        if left[e["id"]]: e["why"] = "waits for an entry this file does not have"

    # Whose each key is: the seat of the first entry that let it in.
    passed = sorted((e for e in judged if not e["why"]), key=lambda e: e["place"])
    maker, holds = "ed25519:" + seen[core]["writer"].hex(), {"ed25519:" + seen[core]["writer"].hex(): core}
    for e in passed:
        if e["kind"] == "writer": holds.setdefault("ed25519:" + e["says"]["key"], e["id"] if e["says"]["how"] == "added" else e["seat"][1])

    # The first `out` of each owner's seat that the creator's seat ever named as a computer of the same person (3.3).
    named = {holds.get(name) for e in passed if e["seat"][1] == core for kind, name in own_links(e) if kind == "device"}
    outs = {}
    for e in passed:
        for kind, name in own_links(e):
            said = re.fullmatch(maker + " (0|[1-9][0-9]{0,9}) ([0-9a-f]{64})", name)
            if kind == "out" and said and int(said[1]) < 2**32 and e["role"] == "owner" and e["seat"][1] in named - {core}:
                last = bytes.fromhex(said[2])
                if last in seen and seen[last]["seat"] and seen[last]["seat"][1] == core: outs.setdefault(e["seat"], (e, last))

    # A removed seat keeps the entries that lead to the last ones a removal names (3.3).
    def reached(seat, last):
        ids = set()
        for at in last:
            while at in seen and seen[at]["seat"][1] == seat and at not in ids: ids.add(at); at = seen[at]["prev"]
        return ids
    def counts(e, kept):
        if e["why"]: return False
        while True:
            seat = e["seat"][1]
            if seat in kept and e["id"] not in kept[seat]: return False
            if seat == core: return True
            e = seen[seat]
    removals = sorted((e for e in passed if e["kind"] == "writer_removed"), key=lambda e: (e["seat"], e["place"]))
    def applied(taken, either):
        kept = {core: reached(core, [last for _, last in taken])} if taken else {}
        for r in removals:
            seat = bytes.fromhex(r["says"]["seat"])
            if counts(r, kept) or r["seat"][1] == core and seat in either:
                kept.setdefault(seat, set()).update(reached(seat, r["parents"]))
        return kept
    taken = []
    for out in (outs[seat] for seat in sorted(outs)):
        if counts(out[0], applied(taken or [out], ())): taken.append(out)
    kept = applied(taken, {e["seat"][1] for e, _ in taken})

    # What the entries that count say about each other (6.5, 6.6).
    counted = sorted((e for e in seen.values() if counts(e, kept)), key=lambda e: e["place"])
    deleted = {e["parents"][0] for e in counted if e["kind"] == "deletion"}
    notes = {e["id"]: e for e in counted if e["kind"] == "note" and e["id"] not in deleted}
    said, by = {}, {}
    for e in counted:
        if e["kind"] == "relation": said[tuple(e["parents"][:2])] = e["says"]["rel"]
        if e["kind"] == "note":
            for rel, i in (e["says"] or {}).get("refs", []):
                if RELS(rel, e): said[e["id"], e["parents"][i]] = rel
    for (note, target), rel in said.items():
        if rel == "replaces" and note in notes: by.setdefault(target, []).append(note)
    def leading_to(note):
        found, todo = set(), list(by.get(note, []))
        while todo:
            if (i := todo.pop()) not in found: found.add(i); todo += by.get(i, [])
        return found
    def replaced(note): return any(note not in leading_to(i) for i in leading_to(note))
    live = {i: ((e["says"].get("project") or ""), e["says"].get("subject")) for i, e in notes.items() if e["says"] and not replaced(i)}

    # A key that signed two entries with one number was copied, restored or stolen (6.4).
    numbers, forks = set(), {}
    for e in seen.values():
        key, seq = e["writer"], e["seq"]
        if (key, seq) in numbers: forks[key] = min(seq, forks.get(key, seq))
        numbers.add((key, seq))

    print(f"{len(seen)} entries verify. Not counted: {len(seen) - len(counted)}. Deleted: {len(deleted)}.")
    for e in seen.values():
        if not counts(e, kept): print(f"  {e['id'].hex()[:8]} ({e['kind']}) does not count: {e['why'] or 'its writer had been removed'}")
    for key, seq in sorted(forks.items()): print(f"  {key.hex()[:8]} signed two entries numbered {seq}")
    for subject in sorted({s for s in live.values() if s[1] is not None}):
        same = [i for i in live if live[i] == subject]
        heads = [i.hex()[:8] for i in same if not stands_over([x for x in same if x != i], i, seen)]
        print(f"  {subject[1]}: {'open between' if len(heads) > 1 else 'stands at'} {', '.join(heads)}")

if __name__ == "__main__": verify(sys.argv[1])
