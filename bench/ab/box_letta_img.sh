#!/usr/bin/env bash
# Unpack the letta/letta:0.16.8 image (amd64) into /root/lettaroot without Docker: its own Python,
# packages and Postgres, exactly as it ships. Then run it in a chroot.
set -e
cd /root/lettaimg
TOKEN=$(curl -s "https://auth.docker.io/token?service=registry.docker.io&scope=repository:letta/letta:pull" | python3 -c 'import json,sys;print(json.load(sys.stdin)["token"])')
ACCEPT='application/vnd.oci.image.index.v1+json, application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.v2+json, application/vnd.docker.distribution.manifest.list.v2+json'
DIGEST=$(python3 -c 'import json;m=json.load(open("m.json"));print(next(x["digest"] for x in m["manifests"] if x.get("platform",{}).get("architecture")=="amd64"))')
curl -s -H "Authorization: Bearer $TOKEN" -H "Accept: $ACCEPT" "https://registry-1.docker.io/v2/letta/letta/manifests/$DIGEST" > img.json
curl -s -H "Authorization: Bearer $TOKEN" -H "Accept: $ACCEPT" "https://registry-1.docker.io/v2/letta/letta/blobs/$(python3 -c 'import json;print(json.load(open("img.json"))["config"]["digest"])')" -L > config.json
mkdir -p /root/lettaroot
for L in $(python3 -c 'import json;print(" ".join(l["digest"] for l in json.load(open("img.json"))["layers"]))'); do
  curl -sL -H "Authorization: Bearer $TOKEN" "https://registry-1.docker.io/v2/letta/letta/blobs/$L" -o layer.tgz
  tar xzf layer.tgz -C /root/lettaroot 2>/dev/null || true
done
python3 -c 'import json;c=json.load(open("config.json"))["config"];print("ENTRY",c.get("Entrypoint"),"CMD",c.get("Cmd"),"WD",c.get("WorkingDir"));print("\n".join(c.get("Env",[])))'
du -sh /root/lettaroot
