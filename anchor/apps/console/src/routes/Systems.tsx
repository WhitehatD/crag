import { useState, type ReactNode } from "react";
import { useQuery } from "@tanstack/react-query";
import { api } from "../lib/api";
import { Section, Chip, RefreshBar } from "../components/primitives";
import { ViewHeader, Skeleton } from "../components/explain";
import { IconChevron } from "../components/icons";
import type { SystemsResponse, HealthCheck } from "../lib/types";

// Systems — the v3 machinery page. One decision: "is the machinery working." ALL
// queues/jobs/workers live here and ONLY here, each with a plain-language "what
// this is" header and a collapsed summary that expands for debugging (progressive
// disclosure). Everything v2 sprawled across six panels, contained + explained.

function fmtAge(sec: number | null): string {
  if (sec === null || sec === undefined) return "—";
  if (sec < 60) return `${sec}s`;
  if (sec < 3600) return `${Math.round(sec / 60)}m`;
  if (sec < 86400) return `${Math.round(sec / 3600)}h`;
  return `${Math.round(sec / 86400)}d`;
}

// An accordion block: a plain-language summary line always visible; details on
// expand. `tone` colours the status dot.
function Accordion({
  title,
  what,
  summary,
  tone = "ok",
  children,
  defaultOpen = false,
}: {
  title: string;
  what: string;
  summary: ReactNode;
  tone?: "ok" | "warn" | "danger" | "idle";
  children?: ReactNode;
  defaultOpen?: boolean;
}) {
  const [open, setOpen] = useState(defaultOpen);
  const dot = {
    ok: "var(--color-brand)",
    warn: "var(--color-amber)",
    danger: "var(--color-red)",
    idle: "var(--color-muted)",
  }[tone];
  return (
    <div className="rounded-[12px] border border-[var(--color-border)] bg-[var(--color-surface)]">
      <button
        onClick={() => setOpen((v) => !v)}
        aria-expanded={open}
        className="flex w-full items-center gap-3 px-4 py-3 text-left"
      >
        <span className="inline-block h-2 w-2 shrink-0 rounded-full" style={{ background: dot }} />
        <div className="min-w-0 flex-1">
          <div className="flex items-center gap-2">
            <span className="text-[13px] font-medium text-[var(--color-text)]">{title}</span>
          </div>
          <div className="mt-0.5 num text-[12px] text-[var(--color-muted)]">{summary}</div>
        </div>
        {children && (
          <IconChevron
            size={14}
            className={"shrink-0 text-[var(--color-muted)] transition-transform " + (open ? "rotate-180" : "")}
          />
        )}
      </button>
      {open && children && (
        <div className="border-t border-[var(--color-border)] px-4 py-3">
          <div className="mb-2 text-[11px] leading-snug text-[var(--color-muted)]">{what}</div>
          {children}
        </div>
      )}
    </div>
  );
}

function KV({ k, v, tone }: { k: string; v: ReactNode; tone?: string }) {
  return (
    <div className="flex items-center justify-between border-b border-[var(--color-border)]/60 py-1 text-[12px] last:border-0">
      <span className="text-[var(--color-muted)]">{k}</span>
      <span className="num" style={{ color: tone }}>
        {v}
      </span>
    </div>
  );
}

export default function Systems() {
  const query = useQuery({
    queryKey: ["systems"],
    queryFn: () => api.get<SystemsResponse>("/systems"),
    refetchInterval: 15000,
  });
  const health = useQuery({
    queryKey: ["fail_mode_check"],
    queryFn: () => api.get<HealthCheck>("/fail_mode_check"),
    refetchInterval: 15000,
  });
  const s = query.data;

  const badChecks =
    health.data?.checks.filter((c) => c.status !== "ok" && c.status !== "not_applicable") ?? [];
  const critCheck = badChecks.some((c) => c.severity === "critical");

  const queue = s?.grounding_queue;
  const pendingJobs = queue?.by_status?.pending ?? 0;
  const through = s?.grounding_throughput;
  const emb = s?.embedding;
  const embLag = (emb?.insights_missing ?? 0) + (emb?.principles_missing ?? 0);
  const cap = s?.capture;
  const contra = s?.contradictions;

  return (
    <div className="space-y-4">
      <ViewHeader
        id="systems"
        title="Systems"
        subtitle="The machinery — is everything working, and where is it backed up."
        right={
          <RefreshBar
            updatedAt={query.dataUpdatedAt}
            isFetching={query.isFetching}
            onRefresh={() => {
              query.refetch();
              health.refetch();
            }}
          />
        }
        about={
          <>
            Every queue, worker, and background job lives here and only here — each
            with a plain-language summary and a status dot. Green means healthy;
            expand any block to see the raw counts for debugging. This is where the
            engine is honest about its own internals: grounding throughput, queue
            depth, embedding backlog, capture pipeline, and the contradiction
            detector.
          </>
        }
      />

      {query.isLoading ? (
        <Skeleton rows={6} />
      ) : (
        <Section title="Machinery">
          <div className="space-y-2">
            {/* Daemon self-check */}
            <Accordion
              title="Daemon self-check"
              what="The engine's structured fail-mode check across all classes. Any non-ok class is surfaced below."
              tone={critCheck ? "danger" : badChecks.length ? "warn" : "ok"}
              summary={
                badChecks.length === 0
                  ? "all classes healthy"
                  : `${badChecks.length} flag${badChecks.length > 1 ? "s" : ""}`
              }
            >
              <div className="flex flex-wrap gap-1.5">
                {health.data?.checks.map((c) => {
                  const ok = c.status === "ok";
                  const na = c.status === "not_applicable";
                  const fg = ok
                    ? "#22c55e"
                    : na
                      ? "#a1a1aa"
                      : c.severity === "critical"
                        ? "#ef4444"
                        : "#f59e0b";
                  return (
                    <Chip key={c.class} fg={fg} title={c.detail}>
                      {c.class}: {c.status}
                    </Chip>
                  );
                })}
              </div>
            </Accordion>

            {/* Grounding queue */}
            <Accordion
              title="Grounding queue"
              what="Claims waiting to be (re)verified against reality. Pending jobs drain as workers run; failed jobs retry on a backoff."
              tone={pendingJobs > 100 ? "warn" : "ok"}
              summary={
                queue?.available
                  ? `${pendingJobs.toLocaleString()} pending · oldest ${fmtAge(queue.oldest_pending_age_sec)}`
                  : "not migrated"
              }
            >
              {queue?.available && (
                <div>
                  {Object.entries(queue.by_status).map(([k, v]) => (
                    <KV
                      key={k}
                      k={k}
                      v={v.toLocaleString()}
                      tone={k === "failed" && v > 0 ? "var(--color-red)" : undefined}
                    />
                  ))}
                  <KV k="oldest pending" v={fmtAge(queue.oldest_pending_age_sec)} />
                </div>
              )}
            </Accordion>

            {/* Grounding throughput */}
            <Accordion
              title="Grounding throughput (24h)"
              what="How much verification actually ran in the last day, and how it split between pass and fail verdicts."
              tone={through?.available ? "ok" : "idle"}
              summary={
                through?.available
                  ? `${through.jobs_24h.toLocaleString()} checks · ${through.verdict_24h.pass ?? 0} pass / ${through.verdict_24h.fail ?? 0} fail`
                  : "no history yet"
              }
            >
              {through?.available && (
                <div>
                  <KV k="checks (24h)" v={through.jobs_24h.toLocaleString()} />
                  {Object.entries(through.verdict_24h).map(([k, v]) => (
                    <KV
                      key={k}
                      k={`verdict: ${k}`}
                      v={v.toLocaleString()}
                      tone={k === "fail" ? "var(--color-red)" : "var(--color-brand)"}
                    />
                  ))}
                </div>
              )}
            </Accordion>

            {/* Embedding backlog */}
            <Accordion
              title="Embedding backlog"
              what="Active rows still missing a vector embedding. A backlog means recall can't yet find these by meaning; the backfill job drains it."
              tone={embLag > 0 ? "warn" : "ok"}
              summary={
                emb?.available
                  ? embLag === 0
                    ? "fully embedded"
                    : `${embLag.toLocaleString()} awaiting embedding`
                  : "not migrated"
              }
            >
              {emb?.available && (
                <div>
                  <KV k="insights missing" v={emb.insights_missing.toLocaleString()} />
                  <KV k="principles missing" v={emb.principles_missing.toLocaleString()} />
                </div>
              )}
            </Accordion>

            {/* Capture pipeline */}
            <Accordion
              title="Capture pipeline"
              what="Items captured from real sessions, waiting to be triaged into insights. Tier-2 needs human approval (see Needs You)."
              tone={(cap?.pending_total ?? 0) > 0 ? "warn" : "ok"}
              summary={
                cap?.available
                  ? `${(cap.pending_total ?? 0).toLocaleString()} pending`
                  : "not migrated"
              }
            >
              {cap?.available &&
                Object.entries(cap.pending_by_tier).map(([k, v]) => (
                  <KV key={k} k={`tier ${k}`} v={v.toLocaleString()} />
                ))}
            </Accordion>

            {/* Contradiction detector */}
            <Accordion
              title="Contradiction detector"
              what="Claim pairs flagged as possibly contradicting. Open pairs await adjudication in Needs You; the detector has a known false-positive rate, so human triage is expected."
              tone={(contra?.open ?? 0) > 0 ? "warn" : "ok"}
              summary={
                contra?.available ? `${(contra.open ?? 0).toLocaleString()} open pairs` : "not migrated"
              }
            />
          </div>
        </Section>
      )}
    </div>
  );
}
