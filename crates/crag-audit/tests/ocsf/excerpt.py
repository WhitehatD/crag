"""Cuts an OCSF schema down to the classes and objects crag-audit uses.

    curl -o 1.5.0.json https://schema.ocsf.io/1.5.0/export/schema
    curl -o 1.10.0.json https://schema.ocsf.io/1.10.0/export/v2/schema
    python excerpt.py 1.5.0.json schema-1.5.0.json
    python excerpt.py 1.10.0.json schema-1.10.0.json

Descriptions are left out, and so are the attributes of profiles, which an
event only has when it names the profile in its metadata.
"""

import json
import sys

CLASSES = ["account_change", "authentication", "entity_management", "api_activity"]
OBJECTS = [
    "actor", "api", "managed_entity", "metadata", "network_endpoint",
    "product", "resource_details", "service", "user",
]  # fmt: skip


def attribute(a):
    out = {k: a[k] for k in ("type", "object_type", "is_array", "requirement", "sibling") if a.get(k)}
    if "enum" in a:
        out["enum"] = {number: value["caption"] for number, value in a["enum"].items()}
    if "@deprecated" in a:
        out["deprecated"] = a["@deprecated"]["since"]
    return out


def part(p):
    out = {k: p[k] for k in ("uid", "caption", "category_uid", "category_name", "constraints") if p.get(k)}
    if "@deprecated" in p:
        out["deprecated"] = p["@deprecated"]["since"]
    own = {n: a for n, a in p["attributes"].items() if not a.get("profile") and not a.get("profiles")}
    out["attributes"] = {name: attribute(own[name]) for name in sorted(own)}
    return out


source, target = sys.argv[1:]
with open(source, encoding="utf-8") as f:
    schema = json.load(f)
types = schema.get("types") or schema["dictionary"]["types"]["attributes"]
excerpt = {
    "version": schema["version"],
    "types": {name: t.get("type", name) for name, t in sorted(types.items())},
    "classes": {name: part(schema["classes"][name]) for name in CLASSES},
    "objects": {name: part(schema["objects"][name]) for name in OBJECTS},
}
with open(target, "w", encoding="utf-8", newline="\n") as f:
    json.dump(excerpt, f, indent=1)
    f.write("\n")
