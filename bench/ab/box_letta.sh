#!/usr/bin/env bash
# Letta 0.16.8 on the box: Postgres with pgvector (what its container ships), then its server on :8283.
export DEBIAN_FRONTEND=noninteractive
apt-get install -y -qq postgresql postgresql-16-pgvector >/dev/null 2>&1
service postgresql start >/dev/null 2>&1
su postgres -c "psql -q" <<'SQL'
DO $$ BEGIN IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'letta') THEN CREATE ROLE letta LOGIN SUPERUSER PASSWORD 'letta'; END IF; END $$;
SQL
su postgres -c "createdb -O letta letta" 2>/dev/null || true
su postgres -c "psql -q -d letta -c 'CREATE EXTENSION IF NOT EXISTS vector;'"
/root/lvenv/bin/pip install -q asyncpg pgvector psycopg2-binary fastembed >/dev/null 2>&1
mkdir -p /root/letta && cd /root/letta
setsid nohup env LETTA_PG_URI=postgresql://letta:letta@127.0.0.1:5432/letta HOME=/root/letta \
  /root/lvenv/bin/letta server --port 8283 --host 127.0.0.1 > /root/letta/server.log 2>&1 < /dev/null &
for i in $(seq 1 60); do curl -s -m 2 http://127.0.0.1:8283/v1/health/ >/dev/null && echo LETTA-UP && break; sleep 3; done
tail -n 3 /root/letta/server.log
