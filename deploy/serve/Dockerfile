# crag serve: the server shared memory cores sync through.
#
# The same image runs on crag.sh and on a company's own machine. It builds
# crag for a server alone, and runs it as a non-root user in a distroless image: no
# shell, no package manager. The program everybody downloads has the same server in
# it: `crag serve`.
#
#   docker build -f deploy/serve/Dockerfile -t crag-serve .
#   docker run -d -p 127.0.0.1:8790:8790 -v crag-cores:/data \
#     --read-only --cap-drop ALL --security-opt no-new-privileges \
#     -e CRAG_SERVE_ADMIN_TOKEN=... crag-serve
#
# Configuration, all optional:
#   CRAG_SERVE_ADMIN_TOKEN  admin token (>= 32 chars); else made in /data
#   CRAG_SERVE_URL          where clients reach this server, as they write it
#                           (https://cores.example.com): a core that was meant
#                           for another server is then refused
#   CRAG_SERVE_GRANT_KEY    base64 Ed25519 public key of an account service
#                           whose signed grants may make cores
#   CRAG_SERVE_ACCOUNTS_URL where that account service is reached, to ask it
#                           about plans and to tell it what happened. Entries go
#                           nowhere without its yes, so set it once the service
#                           answers GET /v1/cores/covered/<core id>
#   CRAG_SERVE_WITNESSES    a file with a line for each witness of the public
#                           list: its key, then the https:// address it is
#                           asked at. Without one the times on the list are
#                           this server's word, and every device says so
#   CRAG_SERVE_QUORUM       how many of them have to sign (more than half;
#                           that is also what is taken when it is not set)
#   CRAG_SERVE_TRUST        a TOML file: whose tokens sign people and jobs in,
#                           such as the company's login. crates/crag-principal
#                           has the settings. Needs CRAG_SERVE_URL
#   CRAG_SERVE_RULES        a Cedar file: what whoever signs in may do, besides
#                           the rules every core starts with
#   CRAG_SERVE_COMPANY_KEYS a TOML file that names the key in a company's own
#                           cloud which locks every entry here once more, on AWS,
#                           Google Cloud, Azure or HashiCorp Vault. The form is
#                           in crates/crag/src/serve/company.rs. The server signs
#                           in to the first three as the machine it runs on, or
#                           with their usual variables
#
# With CRAG_SERVE_URL set the server keeps a public list: a code for every
# entry, never its words. Its files are list/, list.key and list.pub in /data,
# and list.pub is what a witness is given. Keep all of them in the same backup
# as cores.db. A list that is put back to an earlier day would contradict what
# devices were shown, so the server stops it and says so in its log; notes go
# on syncing. To start another list, move the three away.
#
# The other files in /data belong into that backup too:
#   people.key          signs whose a computer is. Without it every device is told
#                       that the server has another key, and believes nothing it
#                       says of people until somebody runs `crag core take-list`
#   destroyed.key       signs the records of keys that were destroyed. A record
#                       from before is checked with the old one
#   company-<n>.token   opens the key in a company's Vault. Without it the company
#                       has to give this server another one
#   admin.token         the admin token, when none is given above
# Somebody who has the backup has all of these, so they can pose as this server.
# They still cannot read a note.

FROM rust:1.99.1-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
# `crag check setup` has these in it.
COPY check/workflows ./check/workflows
COPY check/app.json ./check/app.json
RUN cargo build --release --locked -p crag --no-default-features --features server
RUN strip target/release/crag && mkdir /data

FROM gcr.io/distroless/cc-debian12:nonroot
COPY --from=build /src/target/release/crag /usr/local/bin/crag
# Owned by the runtime user, so a volume mounted here is writable without root.
COPY --from=build --chown=65532:65532 /data /data
# The C library gives each thread a pool of memory of its own and keeps what was freed
# there. With one pool for all of them the server stays within 64 MB, also while large
# pages of several cores are opened with companies' keys at once.
ENV MALLOC_ARENA_MAX=1
USER nonroot:nonroot
VOLUME ["/data"]
EXPOSE 8790
HEALTHCHECK --interval=15s --timeout=5s --start-period=10s --retries=3 \
  CMD ["/usr/local/bin/crag", "serve-health", "http://127.0.0.1:8790/health"]
ENTRYPOINT ["/usr/local/bin/crag", "serve", "--data", "/data", "--bind", "0.0.0.0", "--port", "8790"]
