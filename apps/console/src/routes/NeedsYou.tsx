import { useEffect, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { api } from "../lib/api";
import { Section, Chip, RefreshBar, ageOf } from "../components/primitives";
import { ViewHeader, Skeleton } from "../components/explain";
import type { InboxResponse, InboxItem } from "../lib/types";

// Needs You — the v3 inbox. One decision: "what needs my judgment." TRUE-T2 only
// (the /inbox aggregate already unifies pending dispositions, grounding proposals,
// contradiction pairs, and stale rules into ONE shape). Quiet-by-default: the
// empty state is a positive, not a blank panel. Keyboard-driven (j/k to move).
//
// This surface is read-first: the action buttons DEEP-LINK into the existing
// review/grounding surfaces where the mutating endpoints live, so the inbox owns
// no mutation logic (design law: no surface owns logic).

const KIND_LABEL: Record<string, string> = {
  t2_disposition: "triage",
  grounding_proposal: "proposal",
  contradiction: "contradiction",
  stale_rule: "stale rule",
};

const KIND_TONE: Record<string, string> = {
  t2_disposition: "#22d3ee",
  grounding_proposal: "#a78bfa",
  contradiction: "#f59e0b",
  stale_rule: "#ef4444",
};

function EvidenceLine({ evidence }: { evidence: Record<string, unknown> }) {
  const parts = Object.entries(evidence)
    .filter(([, v]) => v !== null && v !== undefined && v !== "")
    .map(([k, v]) => `${k}: ${String(v)}`);
  if (parts.length === 0) return null;
  return (
    <div className="num mt-1 flex flex-wrap gap-x-3 text-[11px] text-[var(--color-muted)]">
      {parts.map((p, i) => (
        <span key={i}>{p}</span>
      ))}
    </div>
  );
}

function ItemRow({ item, active }: { item: InboxItem; active: boolean }) {
  const tone = KIND_TONE[item.kind] ?? "var(--color-muted)";
  return (
    <li
      data-inbox-item
      className="rounded-[10px] border px-4 py-3 transition-colors"
      style={{
        borderColor: active ? "var(--color-focus)" : "var(--color-border)",
        background: active ? "var(--color-surface-2)" : "var(--color-surface)",
      }}
    >
      <div className="flex flex-wrap items-center gap-2">
        <Chip fg={tone}>{KIND_LABEL[item.kind] ?? item.kind}</Chip>
        <span className="text-[13px] font-medium text-[var(--color-text)]">
          {item.title}
        </span>
        <span className="num ml-auto text-[11px] text-[var(--color-muted)]">
          {ageOf(item.created_at)}
        </span>
      </div>
      <div className="mt-1 text-[12px] leading-snug text-[var(--color-muted)]">{item.why}</div>
      <EvidenceLine evidence={item.evidence} />
      <div className="mt-2 flex flex-wrap gap-1.5">
        {item.actions.map((a) => (
          <Chip key={a}>{a}</Chip>
        ))}
      </div>
    </li>
  );
}

export default function NeedsYou() {
  const query = useQuery({
    queryKey: ["inbox"],
    queryFn: () => api.get<InboxResponse>("/inbox?limit=200"),
    refetchInterval: 15000,
  });
  const items = query.data?.items ?? [];
  const [cursor, setCursor] = useState(0);

  // j/k keyboard navigation over the list (Superhuman-style). No mutation here —
  // the actions deep-link out — so enter/approve are intentionally not bound yet.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.target instanceof HTMLInputElement || e.target instanceof HTMLTextAreaElement) return;
      if (e.key === "j") setCursor((c) => Math.min(items.length - 1, c + 1));
      if (e.key === "k") setCursor((c) => Math.max(0, c - 1));
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [items.length]);

  return (
    <div className="space-y-4">
      <ViewHeader
        id="needs-you"
        title="Needs You"
        subtitle="The inbox — everything awaiting your judgment, in one place."
        right={
          <RefreshBar
            updatedAt={query.dataUpdatedAt}
            isFetching={query.isFetching}
            onRefresh={() => query.refetch()}
          />
        }
        about={
          <>
            This is the ONE place that lists everything awaiting a human decision:
            tier-2 captures pending approval, grounding resolution proposals,
            claim-level contradiction pairs, and compiled rules whose evidence went
            stale. Humans govern policy, not paperwork — so the loop only surfaces
            TRUE-T2 here. Use <b>j</b>/<b>k</b> to move through the list; each item
            says why you're seeing it. When it's empty, the loop is running itself.
          </>
        }
      />

      <Section
        title={items.length > 0 ? `${items.length} awaiting you` : "Inbox"}
      >
        {query.isLoading ? (
          <Skeleton rows={5} />
        ) : items.length === 0 ? (
          <div className="flex flex-col items-center gap-2 px-4 py-16 text-center">
            <div
              className="flex h-12 w-12 items-center justify-center rounded-full"
              style={{ background: "rgba(34,197,94,0.12)" }}
            >
              <span style={{ color: "var(--color-brand)", fontSize: 22 }}>✓</span>
            </div>
            <div className="text-[15px] font-medium text-[var(--color-text)]">
              Nothing needs you
            </div>
            <div className="max-w-sm text-[12px] leading-relaxed text-[var(--color-muted)]">
              The loop is running itself — capturing, grounding, and distilling
              without a decision waiting on you. New items land here the moment
              your judgment is required.
            </div>
          </div>
        ) : (
          <ul className="space-y-2">
            {items.map((it, i) => (
              <ItemRow key={it.id} item={it} active={i === cursor} />
            ))}
          </ul>
        )}
      </Section>
    </div>
  );
}
