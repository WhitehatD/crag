# Share a memory through your own server

`crag serve` is the server that shared memories go through. It is the same program as
crag. The notes are sealed before they reach it, so it cannot read them. It does see
some things around them, and [SECURITY.md](../../SECURITY.md#what-is-encrypted-when-you-share)
lists those.

You need a computer that is always on, and an address with HTTPS that everybody can
reach. This page uses `https://cores.example.com`.

## 1. Start the server

Install crag there without connecting any agent.

```bash
curl -fsSL https://crag.sh/install.sh | CRAG_NO_INIT=1 sh
```

Then start it.

```bash
CRAG_SERVE_URL=https://cores.example.com ~/.crag/bin/crag serve
```

It listens on `127.0.0.1:8790`, so only that computer can reach it. It runs until you
stop it, so let your system start it, for example with systemd. `CRAG_SERVE_URL` is the
address the others use. With it the server refuses a memory that was meant for another
server.

You can also run it with Docker, from the top of this repository.

```bash
docker build -f deploy/serve/Dockerfile -t crag-serve .
docker run -d --restart unless-stopped -p 127.0.0.1:8790:8790 -v crag-cores:/data \
  --read-only --cap-drop ALL --security-opt no-new-privileges \
  -e CRAG_SERVE_URL=https://cores.example.com \
  -e CRAG_SERVE_ADMIN_TOKEN=<at least 32 random characters> crag-serve
```

## 2. Put HTTPS in front

`crag serve` has no HTTPS of its own. A web server on the same computer adds it. With
[Caddy](https://caddyserver.com) this is the whole file.

```text
cores.example.com {
	reverse_proxy 127.0.0.1:8790
}
```

The certificate has to come from a public authority, as Caddy's does. crag refuses one
that your company signed itself.

## 3. Find the admin token

Whoever has this token can put a memory on the server. At its first start the server
wrote one to `~/.crag/serve/admin.token`, unless you gave it one in
`CRAG_SERVE_ADMIN_TOKEN`. Hand it only to the people who may share a memory. Those who
join do not need it.

## 4. Share a memory

Emily does this once, on her own computer. A shared memory is called a core, and its
name has two parts.

```bash
crag core new acme/shop

cd shop
crag core use acme/shop
git add .crag/core
git commit -m "Share this project's memory"

crag core share acme/shop --server https://cores.example.com --admin-token <the token>
```

`crag core use` writes the file `.crag/core`, and from then on what agents save in this
repository goes to `acme/shop`. Once the file is committed, that is so for everybody who
has the repository. Older notes stay where they are. `crag core move acme/shop 12` puts
note 12 into the shared memory. A note that holds what looks like a key or a password
stays where it is until you add `--anyway`.

## 5. Let somebody in

```bash
crag core invite acme/shop --label josh
```

That prints one long line. It lets one person in, once, within seven days, and whoever
uses it first is in. So send it where only Josh reads it.

Josh runs this on his computer.

```bash
crag core join <the line>
```

When he has the commit with `.crag/core`, his agents save to the same memory. New notes
reach the others within about five minutes, and `crag core sync` brings them at once.

## Later

- `crag core log acme/shop` shows who came, who went and what was done.
- `crag core remove-member acme/shop josh` ends Josh's access and gives the memory a new
  key. What he already had stays with him.
- Everything the server has is in one folder, `~/.crag/serve`, or `/data` in the
  container. Stop the server before you copy it.
- After you put a copy back, each computer sends what the server lost since, by itself, at its
  next sync. Whoever joined after the copy was made needs a new invite.
- `crag core delete acme/shop` takes the memory off the server. It asks you first, and a
  script says `--yes`. The notes stay on the computers that had them.
