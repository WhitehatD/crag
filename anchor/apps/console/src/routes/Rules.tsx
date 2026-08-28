import { useQuery } from "@tanstack/react-query";
import { useMemo } from "react";
import { api } from "../lib/api";
import { useUrlState } from "../lib/urlstate";
import {
  Section,
  Chip,
  VerdictChip,
  RefreshBar,
  Input,
  truncate,
} from "../components/primitives";
import { ViewHeader, TeachingEmpty, Skeleton } from "../components/explain";
import type { RulesResponse, RuleRow } from "../lib/types";

// Rules — the v3 payoff view: memory become law. One decision: "what is this
// thing enforcing right now, and is it still true." Renders the /rules aggregate:
// compile-eligible principles, their live claim-health rollups, and a re-distill
// flag when the evidence drifted. This view is the one an evaluator screenshots.

function RuleCard({ r }: { r: RuleRow }) {
  const cs = r.checks_summary;
  return (
    <div
      className="rounded-[12px] border bg-[var(--color-surface)] px-4 py-3"
      style={{ borderColor: r.stale ? "var(--color-red)" : "var(--color-border)" }}
    >
      <div className="flex flex-wrap items-center gap-2">
        <VerdictChip verdict={r.claim_health} />
        <span className="num text-[11px] text-[var(--color-muted)]">
          principle #{r.principle_id}
        </span>
        {r.project && <Chip>{r.project}</Chip>}
        <span className="num ml-auto text-[11px]" style={{ color: "var(--color-muted)" }}>
          conf {r.confidence.toFixed(2)}
        </span>
        {r.stale && <Chip fg="#ef4444">re-distill recommended</Chip>}
      </div>

      <p className="mt-2 text-[13px] leading-relaxed">{r.text}</p>

      {/* check coverage — THE-LOOP has no verdict, so there is no fraction to
          color like a pass rate; `different` is the one count worth naming,
          same vocabulary as the Memory cockpit hero and ProjectCard. */}
      <div className="mt-3">
        <div className="mb-1 flex items-center justify-between text-[11px] text-[var(--color-muted)]">
          <span>checks</span>
          <span className="num" style={{ color: cs.different > 0 ? "var(--color-red)" : "var(--color-muted)" }}>
            {cs.total === 0 ? "no-check" : `${cs.different} different · ${cs.total} total`}
          </span>
        </div>
        {cs.total > 0 && (
          <div className="h-1.5 w-full overflow-hidden rounded-full bg-[var(--color-surface-2)]">
            <div
              className="h-full rounded-full"
              style={{
                width: `${Math.max(2, Math.min(100, (cs.confirmed / cs.total) * 100))}%`,
                background: cs.different > 0 ? "var(--color-red)" : "var(--color-brand)",
              }}
            />
          </div>
        )}
        {cs.total > 0 && (
          <div className="num mt-1 flex flex-wrap gap-x-3 text-[11px] text-[var(--color-muted)]">
            <span>{cs.confirmed} confirmed</span>
            {cs.different > 0 && <span style={{ color: "var(--color-red)" }}>{cs.different} different</span>}
            {cs.unresolved > 0 && <span>{cs.unresolved} unresolved</span>}
          </div>
        )}
      </div>

      {r.tags && (
        <div className="mt-2 flex flex-wrap gap-1.5">
          {r.tags.split(",").filter(Boolean).slice(0, 8).map((t, i) => (
            <Chip key={i}>{truncate(t.trim(), 24)}</Chip>
          ))}
        </div>
      )}
    </div>
  );
}

export default function Rules() {
  const query = useQuery({
    queryKey: ["rules"],
    queryFn: () => api.get<RulesResponse>("/rules"),
    refetchInterval: 30000,
  });
  const [q, setQ] = useUrlState("q");

  const rules = query.data?.rules ?? [];
  const filtered = useMemo(() => {
    const needle = q.trim().toLowerCase();
    if (!needle) return rules;
    return rules.filter(
      (r) =>
        r.text.toLowerCase().includes(needle) ||
        (r.project ?? "").toLowerCase().includes(needle) ||
        (r.tags ?? "").toLowerCase().includes(needle),
    );
  }, [rules, q]);

  const staleCount = rules.filter((r) => r.stale).length;

  return (
    <div className="space-y-4">
      <ViewHeader
        id="rules"
        title="Rules"
        subtitle="Memory become law — what the engine is enforcing right now."
        right={
          <RefreshBar
            updatedAt={query.dataUpdatedAt}
            isFetching={query.isFetching}
            onRefresh={() => query.refetch()}
          />
        }
        about={
          <>
            These are the compiled governance rules distilled from memory — the
            principles whose core claims roll up fresh enough to become law. Each
            shows its live <b>claim-health</b>: the fraction of its supporting claims
            still verified against reality. When a rule's evidence drifts, it's
            flagged <b>re-distill recommended</b> — the rule is still enforced, but
            its proof went stale. This is the payoff: memory that earned its way into
            the files every agent obeys.
          </>
        }
      />

      <div className="grid grid-cols-2 gap-3 sm:grid-cols-3">
        <div className="rounded-[12px] border border-[var(--color-border)] bg-[var(--color-surface)] px-4 py-3">
          <div className="text-[11px] uppercase tracking-wide text-[var(--color-muted)]">
            Compiled rules
          </div>
          <div className="num mt-1 text-2xl">{rules.length.toLocaleString()}</div>
        </div>
        <div className="rounded-[12px] border border-[var(--color-border)] bg-[var(--color-surface)] px-4 py-3">
          <div className="text-[11px] uppercase tracking-wide text-[var(--color-muted)]">
            Stale (re-distill)
          </div>
          <div
            className="num mt-1 text-2xl"
            style={{ color: staleCount > 0 ? "var(--color-amber)" : "var(--color-brand)" }}
          >
            {staleCount.toLocaleString()}
          </div>
        </div>
      </div>

      <Section title="Enforced rules">
        <div className="mb-3">
          <Input value={q} onChange={setQ} placeholder="filter rules by text, project, or tag" />
        </div>
        {query.isLoading ? (
          <Skeleton rows={5} />
        ) : filtered.length === 0 ? (
          <TeachingEmpty title={rules.length === 0 ? "No rules yet" : "No rules match"}>
            {rules.length === 0
              ? "A principle becomes law once its core claims stay fresh — then crag distills it into the governance files agents obey. As the loop verifies your memory, compiled rules appear here."
              : "No compiled rules match this filter."}
          </TeachingEmpty>
        ) : (
          <div className="grid grid-cols-1 gap-3 lg:grid-cols-2">
            {filtered.map((r) => (
              <RuleCard key={r.principle_id} r={r} />
            ))}
          </div>
        )}
      </Section>
    </div>
  );
}
