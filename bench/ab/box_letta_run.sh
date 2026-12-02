#!/usr/bin/env bash
# letta/letta:0.16.8, unpacked from its image into /root/lettaroot, run in a chroot with its own Python
# and packages and its own startup script (migrations, then the server on :8283). The box cannot mount,
# so instead of the image's bundled Postgres it uses the box's Postgres 16 with pgvector on :5432
# (LETTA_PG_URI, which its startup script supports). The chroot shares the box's network.
R=/root/lettaroot
pg_ctlcluster 16 main start 2>/dev/null || true
for i in $(seq 1 20); do pg_isready -q -h 127.0.0.1 && break; sleep 1; done
su postgres -c "psql -q" <<'SQL'
DO $$ BEGIN IF NOT EXISTS (SELECT FROM pg_roles WHERE rolname = 'letta') THEN CREATE ROLE letta LOGIN SUPERUSER PASSWORD 'letta'; END IF; END $$;
SQL
su postgres -c "createdb -O letta letta" 2>/dev/null || true
su postgres -c "psql -q -d letta -c 'CREATE EXTENSION IF NOT EXISTS vector;'"
cp /etc/resolv.conf $R/etc/resolv.conf
mkdir -p $R/tmp && chmod 1777 $R/tmp
mkdir -p /root/letta
setsid nohup chroot $R /usr/bin/env -i \
  PATH=/app/.venv/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:/usr/lib/postgresql/15/bin \
  LANG=en_US.utf8 VIRTUAL_ENV=/app/.venv LETTA_ENVIRONMENT=DEV LETTA_TELEMETRY_ENABLED=false HOME=/root \
  LETTA_PG_URI=postgresql://letta:letta@127.0.0.1:5432/letta \
  /bin/bash -c 'cd /app && ./letta/server/startup.sh' \
  > /root/letta/server.log 2>&1 < /dev/null &
for i in $(seq 1 100); do curl -s -m 2 http://127.0.0.1:8283/v1/health/ >/dev/null && echo LETTA-UP && break; sleep 3; done
tail -n 4 /root/letta/server.log
