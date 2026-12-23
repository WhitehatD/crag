"""Every file training uses, fetched and checked against sources.json, into ./raw. No account token is sent."""
import hashlib, json, os, sys, urllib.request

HERE = os.path.dirname(os.path.abspath(__file__))


def sources():
    return json.load(open(os.path.join(HERE, "sources.json"), encoding="utf-8"))


def path(raw, group, f):
    return os.path.join(raw, group, f.get("as") or f["url"].rsplit("/", 1)[1])


def fetch(raw, group, f):
    p = path(raw, group, f)
    os.makedirs(os.path.dirname(p), exist_ok=True)
    if not os.path.exists(p):
        with urllib.request.urlopen(f["url"], timeout=120) as r, open(p + ".part", "wb") as o:
            while b := r.read(1 << 20):
                o.write(b)
        os.replace(p + ".part", p)
    h = hashlib.sha256()
    with open(p, "rb") as i:
        while b := i.read(1 << 20):
            h.update(b)
    if h.hexdigest() != f["sha256"]:
        sys.exit(f"{p} is not the file sources.json names: {h.hexdigest()}")
    print(f"{group:10} {os.path.getsize(p) / 1e6:8.1f} MB  {os.path.basename(p)}", flush=True)


if __name__ == "__main__":
    s = sources()
    raw = sys.argv[1] if len(sys.argv) > 1 else "raw"
    for group, x in {**s["models"], **s["texts"]}.items():
        for f in x["files"]:
            fetch(raw, group, f)
