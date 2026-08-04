"""Entity extraction for crag-anchor insights/principles."""
import re

# Common infrastructure service names used as entity-extraction hints. Extend
# this set for your own stack (it only affects how service entities are tagged
# for graph traversal — unknown services are simply not linked as `service`).
SERVICES = {"nginx", "cloudflare", "postgres", "redis", "flyway",
            "claude-code", "mcp", "prometheus", "grafana", "traefik", "caddy"}

ENV_VAR_BLOCKLIST = {"JSON", "HTTP", "HTTPS", "SQL", "FROM", "WHERE",
                     "BEGIN", "RSA", "AKIA", "USD", "EUR", "TODO", "FIXME",
                     "NOTE", "WARN", "INFO", "ERROR", "DEBUG", "TRUE", "FALSE",
                     "NULL", "NONE"}

VALID_TLDS = {"eu", "com", "net", "org", "io", "dev", "sh", "app", "ai", "tech"}

# HTTP/status codes to exclude from port extraction
_HTTP_STATUS_RE = re.compile(r"(?:HTTP|status|response|code)\s*[:/]?\s*\d*\s*$", re.I)

_PATTERNS = {
    # Port: preceded by ':' or 'port'/'listen'/'on port'. NOT followed by a dot (IP fragment)
    # or by '-\d' (line-range like :89-97). \b prevents partial-number matches.
    "port": re.compile(r"(?::|port\s+|listen\s+|on\s+port\s+)(\d{2,5})\b(?![-]\d|[.]\d)", re.I),
    "ip": re.compile(r"\b((?:\d{1,3}\.){3}\d{1,3})\b"),
    "domain": re.compile(r"\b([a-z0-9](?:[a-z0-9-]*[a-z0-9])?(?:\.[a-z0-9](?:[a-z0-9-]*[a-z0-9])?)+)\b"),
    # Windows drive prefix captured when present (D:/x or D:\x) — stripping it
    # made windows paths look unix-absolute and thus never laptop-resolvable.
    "path": re.compile(r"((?:[A-Za-z]:)?[/\\][a-zA-Z0-9_./\\-]{4,})"),
    "service": re.compile(r"\b(" + "|".join(re.escape(s) for s in SERVICES) + r")\b", re.I),
    "classname": re.compile(r"\b([A-Z][a-zA-Z0-9]+(?:Service|Controller|Repository|Manager|Handler|Client|Worker|Builder|Factory|Authenticator|Config))\b"),
    "env_var": re.compile(r"\b([A-Z][A-Z0-9_]{4,})\b"),
    "file": re.compile(r"\b([a-zA-Z0-9_-]+\.(ps1|py|md|sql|ts|tsx|java|sh|yaml|yml|json|conf|toml|kts))\b"),
}

SKIP_IPS = {"0.0.0.0", "127.0.0.1", "255.255.255.255", "1.1.1.1"}

# File extensions used to filter domains that look like filenames
_FILE_EXTENSIONS = re.compile(r"\.(ps1|py|md|sql|ts|tsx|java|sh|yaml|yml|json|conf|toml|kts|log|txt|cfg|ini|xml|html|css|js|rb|go|rs)$", re.I)


def extract_entities(content: str) -> list:
    """Extract named entities from a text string.

    Returns a list of dicts: [{"entity": ..., "entity_type": ..., "raw_match": ...}, ...]
    Deduplication is applied per (entity.lower(), entity_type) pair.
    """
    if not content:
        return []
    seen = set()
    out = []

    def add(entity, etype, raw):
        key = (entity.lower(), etype)
        if key not in seen:
            seen.add(key)
            out.append({"entity": entity, "entity_type": etype, "raw_match": raw})

    # --- ports ---
    for m in _PATTERNS["port"].finditer(content):
        port_str = m.group(1)
        port_num = int(port_str)
        # Skip HTTP status-code range (100-599) when preceded by HTTP/status context
        if 100 <= port_num <= 599:
            prefix = content[max(0, m.start() - 20):m.start()]
            if re.search(r"(HTTP|status|response|code)\s*[:/]?\s*$", prefix, re.I):
                continue
        if 1 <= port_num <= 65535:
            add(port_str, "port", m.group(0))

    # --- IPs ---
    for m in _PATTERNS["ip"].finditer(content):
        ip = m.group(1)
        if ip in SKIP_IPS:
            continue
        octets = ip.split(".")
        if all(0 <= int(o) <= 255 for o in octets):
            add(ip, "ip", ip)

    # --- domains ---
    for m in _PATTERNS["domain"].finditer(content):
        d = m.group(1).lower()
        # Must have at least two labels (a.b)
        parts = d.split(".")
        if len(parts) < 2:
            continue
        tld = parts[-1]
        if tld not in VALID_TLDS:
            continue
        # Filter out filenames disguised as domains (engine.db, app.py)
        if _FILE_EXTENSIONS.search(d):
            continue
        add(d, "domain", m.group(0))

    # --- paths ---
    # A real filesystem path is one of:
    #   (a) drive-absolute  — D:\... or C:/...        (self-delimiting, any OS's
    #       author machine; kept verbatim, never truncated), or
    #   (b) boundary-clean absolute — a leading separator NOT glued to a word
    #       char, with >=2 non-empty segments (e.g. "/usr/bin/python").
    # REJECTED: prose slashes where the separator is glued to a preceding word
    # or number ("Fable/Opus-class" -> "/Opus-class", "90/30/1" -> "/30/1",
    # "brain/db/brain.db" -> truncated "/db/brain.db"). A truncated/garbage path
    # entity is worse than none: it yields `test -e '<garbage>'` -> false FAIL.
    for m in _PATTERNS["path"].finditer(content):
        raw = m.group(1)
        p = raw.rstrip(".,;:)\"'")  # sentence punctuation, not path chars
        if len(p) < 5:
            continue
        has_drive = bool(re.match(r"^[A-Za-z]:[\\/]", p))
        if has_drive:
            add(p, "path", p)
            continue
        # Non-drive: leading separator must be at a boundary (start / space /
        # quote / paren / '='), never glued to an alnum or '._-' (prose slash).
        start = m.start(1)
        prev = content[start - 1] if start > 0 else ""
        if prev and (prev.isalnum() or prev in "._-"):
            continue
        segments = [s for s in p.replace("\\", "/").split("/") if s]
        if len(segments) < 2:
            continue
        add(p, "path", p)

    # --- services ---
    for m in _PATTERNS["service"].finditer(content):
        add(m.group(1).lower(), "service", m.group(0))

    # --- classnames ---
    for m in _PATTERNS["classname"].finditer(content):
        add(m.group(1), "classname", m.group(0))

    # --- env vars ---
    for m in _PATTERNS["env_var"].finditer(content):
        v = m.group(1)
        if v in ENV_VAR_BLOCKLIST:
            continue
        # Require underscore to filter out plain acronyms like 'VPS', 'CPU'
        if "_" not in v:
            continue
        add(v, "env_var", v)

    # --- files ---
    for m in _PATTERNS["file"].finditer(content):
        add(m.group(1), "file", m.group(0))

    return out

