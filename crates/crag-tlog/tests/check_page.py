"""Checks a page of `crag core prove` without crag. Needs Python 3.11 and the `cryptography` package.

    python check_page.py page.txt

It says what the proof in the page shows, and nothing of what the page says beside it. Whose list
it is, is for you to compare: anybody can make one."""
import hashlib, json, sys
from base64 import b64decode, urlsafe_b64decode
from datetime import datetime, timezone
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PublicKey

BEGIN, END = "-----BEGIN CRAG PROOF-----", "-----END CRAG PROOF-----"
LIST, WITNESS = 1, 4  # the first byte of a key: what kind of signature it makes

def need(ok, why):
    if not ok: raise ValueError(why)

def sha256(*parts): return hashlib.sha256(b"".join(parts)).digest()

def record(purpose, *parts):
    """What the record hashes or signs for one purpose (crag-record, 2.1)."""
    name = f"crag-record/{purpose}/v2".encode()
    return b"crag\0" + bytes([len(name)]) + name + b"".join(len(p).to_bytes(8, "big") + p for p in parts)

def raw(text): return urlsafe_b64decode(text + "=" * (-len(text) % 4))

def signed(key, signature, text, what):
    try: Ed25519PublicKey.from_public_bytes(key).verify(signature, text)
    except Exception: raise ValueError(f"{what} does not verify")

def note(line, core):
    """The words of an entry, the key that signed it, and its code on the list."""
    v = json.loads(line)
    header, signature, blinder = raw(v["h"]), raw(v["s"]), raw(v["b"])
    words = line[line.index('"p":') + 4:line.rindex(',"s":"')].encode()
    need(header[0] == 2 and header[1] == 3 and len(header) == 148 + 32 * header[146], "it is not a note")
    need(header[2:34] == bytes.fromhex(core), "it is a note of another memory")
    need(sha256(record("payload", blinder, words)) == header[114:146], "the words are not the ones signed")
    name = sha256(record("entry", header))
    signed(header[34:66], signature, record("signature", name), "the signature of the note")
    return json.loads(words), header[34:66], sha256(record("leaf", name, signature))

def key_of(text, kind):
    """The name, the short id and the bytes of a key (C2SP signed-note)."""
    name, short, key = text.split("+", 2)
    key = b64decode(key)
    need(key[0] == kind and len(key) == 33 and short_of(name, key) == bytes.fromhex(short), "a key is damaged")
    return name, bytes.fromhex(short), key[1:]

def short_of(name, key): return sha256(name.encode(), b"\n", key)[:4]

def times(text, lines, keys):
    """When each of these keys signed a state of the list (C2SP tlog-cosignature)."""
    found = {}
    for name, short, key in keys:
        for who, signature in lines:
            if who == name and signature[:4] == short:
                time = int.from_bytes(signature[4:12], "big")
                signed(key, signature[12:], f"cosignature/v1\ntime {time}\n{text}".encode(), f"the signature of {name}")
                found[name] = time
    return found

def is_in(code, index, size, root, path):
    """Whether a code is number `index` of a list of `size` (RFC 9162, 2.1.3.2)."""
    at, last, node = index, size - 1, sha256(b"\0", code)
    if not 0 <= at <= last: return False
    for other in path:
        if last == 0: return False
        if at & 1 or at == last:
            node = sha256(b"\1", other, node)
            while not at & 1 and at: at >>= 1; last >>= 1
        else: node = sha256(b"\1", node, other)
        at >>= 1; last >>= 1
    return last == 0 and node == root

def when(seconds): return datetime.fromtimestamp(seconds, timezone.utc).strftime("%Y-%m-%d %H:%M UTC")

def check(page):
    inside = page[page.rindex(BEGIN) + len(BEGIN):page.rindex(END)]
    v = json.loads(raw("".join(inside.split())))
    need(v["crag_proof"] == 1, "a later version")
    words, writer, code = note(v["entry"], v["core"])

    top, state = v["bundle"].split("\n\n", 1)
    first, index, *path = top.split("\n")
    need(first == "crag.sh/tlog-bundle@v1" and index.startswith("index "), "not a proof of one code")
    text, signatures = state.rsplit("\n\n", 1)
    text += "\n"
    lines = [line.removeprefix("— ").split(" ") for line in signatures.splitlines()]
    lines = [(name, b64decode(signature)) for name, signature in lines]
    name, short, key = key_of(v["list"]["key"], LIST)
    own = [signature[4:] for who, signature in lines if who == name and signature[:4] == short]
    need(len(own) == 1, "the list did not sign it")
    signed(key, own[0], text.encode(), "the signature of the list")
    origin, size, root = text.splitlines()
    need(origin == name, "a state of another list")
    index = int(index.removeprefix("index "))
    need(is_in(code, index, int(size), b64decode(root), [b64decode(p) for p in path]), "the code is not on the list")

    keys = [key_of(k, WITNESS) for k in v["list"]["witnesses"]]
    need(all(k[2] != key for k in keys), "the list is its own witness")
    signers, enough = times(text, lines, keys), v["list"]["quorum"]
    need(len(signers) >= enough and (enough > len(keys) / 2 if keys else enough == 0), "too few witnesses signed")
    if enough: time = sorted(signers.values())[enough - 1]
    else: time = times(text, lines, [(name, short_of(name, bytes([WITNESS]) + key), key)])[name]

    print(words["story"])
    print(f"\nSigned with key {writer.hex()}\nin memory {v['core']}\nand there by {when(time)}, as code number {index + 1} of the list\n{v['list']['key']}")
    for who, at in signers.items(): print(f"countersigned by {who}, {when(at)}")
    if not signers: print("which no witness has countersigned: the time is the word of whoever keeps it.")

if __name__ == "__main__":
    try: check(open(sys.argv[1], encoding="utf-8").read())
    except (ValueError, KeyError, IndexError, TypeError) as why: sys.exit(f"This proof does not hold: {why}")
