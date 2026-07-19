import { useQuery } from "@tanstack/react-query";
import { api } from "../lib/api";
import { useUrlState, useUrlNumber } from "../lib/urlstate";
import {
  Section,
  Table,
  Row,
  Cell,
  Chip,
  VerdictChip,
  Drawer,
  Input,
  Pager,
  Btn,
  RefreshBar,
  truncate,
  ageOf,
} from "../components/primitives";
import { ViewHeader, TeachingEmpty, Skeleton } from "../components/explain";
import type {
  InsightRow,
  PrincipleRow,
  LineageResponse,
  LineageClaim,
} from "../lib/types";

const LIMIT = 50;

// Browser — the v3 corpus browser with a LINEAGE DRAWER. One decision: "what does
// it know, and can I trust item X." The list reuses /query/insights + /query/
// principles; clicking a row opens the lineage drawer, which renders the ONE
// /lineage/{kind}/{id} aggregate: session -> insight -> claim -> verdict ->
// principle -> compiled rule. That chain IS the product thesis rendered.

// --- lineage drawer ---------------------------------------------------------

function LineageRung({
  label,
  tone,
  children,
  gap,
}: {
  label: string;
  tone?: string;
  children: React.ReactNode;
  gap?: boolean;
}) {
  return (
    <div className="relative pl-6">
      {/* the connecting spine + node dot */}
      <span
        className="absolute left-[6px] top-0 h-full w-px"
        style={{ background: "var(--color-border)" }}
        aria-hidden
      />
      <span
        className="absolute left-0 top-1 h-3 w-3 rounded-full border-2"
        style={{
          borderColor: gap ? "var(--color-border)" : tone ?? "var(--color-focus)",
          background: gap ? "transparent" : "var(--color-surface)",
        }}
        aria-hidden
      />
      <div className="mb-1 text-[11px] uppercase tracking-wide text-[var(--color-muted)]">
        {label}
      </div>
      <div className="pb-4">{children}</div>
    </div>
  );
}

function ClaimRung({ c }: { c: LineageClaim }) {
  return (
    <div className="rounded-[8px] border border-[var(--color-border)] bg-[var(--color-surface)] px-3 py-2">
      <div className="flex flex-wrap items-center gap-2">
        <VerdictChip verdict={c.verdict} />
        {c.predicate_class && <Chip>{c.predicate_class}</Chip>}
        {c.role && <Chip>{c.role}</Chip>}
        <span className="num ml-auto text-[11px] text-[var(--color-muted)]">#{c.id}</span>
      </div>
      <div className="mt-1 text-[12px] leading-snug">{c.text}</div>
      {c.grounding.length > 0 && (
        <ul className="mt-2 space-y-1 border-t border-[var(--color-border)] pt-2">
          {c.grounding.map((g, i) => (
            <li key={i} className="text-[11px] leading-snug">
              <span className="num text-[var(--color-muted)]">{ageOf(g.ts)}</span>{" "}
              <VerdictChip verdict={g.verdict ?? "unverified"} />{" "}
              {g.reasoning && (
                <span className="text-[var(--color-muted)]">{truncate(g.reasoning, 90)}</span>
              )}
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

function LineageDrawer({
  kind,
  id,
  onClose,
}: {
  kind: "insight" | "principle";
  id: number;
  onClose: () => void;
}) {
  const { data, isLoading } = useQuery({
    queryKey: ["lineage", kind, id],
    queryFn: () => api.get<LineageResponse>(`/lineage/${kind}/${id}`),
  });

  return (
    <Drawer
      open
      onClose={onClose}
      title={<span className="num">{kind} #{id} — lineage</span>}
    >
      {isLoading && <Skeleton rows={5} />}
      {data && data.ok === false && (
        <TeachingEmpty title="No lineage">
          {data.error ?? "This item has no evidence chain yet."}
        </TeachingEmpty>
      )}
      {data && data.ok && (
        <div className="space-y-1">
          {/* the item content up top */}
          <p className="mb-4 whitespace-pre-wrap text-[13px] leading-relaxed">
            {String(data.item.content ?? "")}
          </p>

          <LineageRung label="Session" gap={!data.session}>
            {data.session ? (
              <div className="text-[12px]">
                <div className="num text-[var(--color-muted)]">
                  {data.session.session_uuid ?? "—"} · {data.session.date ?? ""}
                </div>
                {data.session.accomplished && (
                  <div className="mt-0.5">{truncate(String(data.session.accomplished), 120)}</div>
                )}
              </div>
            ) : (
              <div className="text-[12px] text-[var(--color-muted)]">
                No session row linked (captured before session lineage, or a
                principle).
              </div>
            )}
          </LineageRung>

          <LineageRung label={`Claims (${data.claims.length})`} gap={data.claims.length === 0}>
            {data.claims.length === 0 ? (
              <div className="text-[12px] text-[var(--color-muted)]">
                Not yet decomposed into atomic claims.
              </div>
            ) : (
              <div className="space-y-2">
                {data.claims.map((c) => (
                  <ClaimRung key={c.id} c={c} />
                ))}
              </div>
            )}
          </LineageRung>

          <LineageRung label="Principle" gap={!data.principle}>
            {data.principle ? (
              <div className="rounded-[8px] border border-[var(--color-border)] bg-[var(--color-surface)] px-3 py-2 text-[12px]">
                <span className="num text-[var(--color-muted)]">#{data.principle.id}</span>{" "}
                {truncate(String(data.principle.content), 140)}
              </div>
            ) : (
              <div className="text-[12px] text-[var(--color-muted)]">
                Not promoted into a principle yet.
              </div>
            )}
          </LineageRung>

          <LineageRung
            label="Compiled rule"
            gap={!data.compiled_rule}
            tone={data.compiled_rule?.stale ? "var(--color-red)" : "var(--color-brand)"}
          >
            {data.compiled_rule ? (
              <div className="flex flex-wrap items-center gap-2 text-[12px]">
                <VerdictChip verdict={data.compiled_rule.claim_health ?? "unverified"} />
                <span className="num text-[var(--color-muted)]">
                  fresh {Math.round((data.compiled_rule.fresh_fraction ?? 0) * 100)}%
                </span>
                {data.compiled_rule.stale && <Chip fg="#ef4444">re-distill</Chip>}
              </div>
            ) : (
              <div className="text-[12px] text-[var(--color-muted)]">
                Not yet law — a principle compiles into governance once its claims
                stay fresh.
              </div>
            )}
          </LineageRung>

          {data.gaps.length > 0 && (
            <div className="mt-2 rounded-[8px] border border-[var(--color-border)] px-3 py-2 text-[11px] text-[var(--color-muted)]">
              <span className="uppercase tracking-wide">chain gaps</span>
              <ul className="mt-1 list-disc pl-4">
                {data.gaps.map((g, i) => (
                  <li key={i}>{g}</li>
                ))}
              </ul>
            </div>
          )}
        </div>
      )}
    </Drawer>
  );
}

// --- list tabs --------------------------------------------------------------

function InsightsTab({ onOpen }: { onOpen: (id: number) => void }) {
  const [q, setQ] = useUrlState("q");
  const [offset, setOffset] = useUrlNumber("offset");
  const query = useQuery({
    queryKey: ["browser_insights", q, offset],
    queryFn: () =>
      api.get<{ rows: InsightRow[]; total: number }>(
        `/query/insights${api.qs({ q, limit: LIMIT, offset })}`,
      ),
    refetchInterval: 20000,
  });
  const { data, isLoading } = query;
  return (
    <Section
      title="Insights"
      right={
        <div className="flex items-center gap-3">
          <RefreshBar
            updatedAt={query.dataUpdatedAt}
            isFetching={query.isFetching}
            onRefresh={() => query.refetch()}
          />
          {data && <Pager offset={offset} limit={LIMIT} total={data.total} onPage={setOffset} />}
        </div>
      }
    >
      <div className="mb-3">
        <Input
          value={q}
          onChange={(v) => {
            setOffset(0);
            setQ(v);
          }}
          placeholder="search insights"
        />
      </div>
      {isLoading && <Skeleton />}
      {data && data.rows.length === 0 && !isLoading && (
        <TeachingEmpty title="No insights match">
          Insights are the engine's raw, confidence-scored memory. Click any row to
          trace its full lineage — the session that produced it, the claims it
          decomposed into, and whether it became law.
        </TeachingEmpty>
      )}
      {data && data.rows.length > 0 && (
        <Table head={["id", "verdict", "type", "project", "conf", "content"]}>
          {data.rows.map((r) => (
            <Row key={r.id} onClick={() => onOpen(r.id)}>
              <Cell mono>{r.id}</Cell>
              <Cell>
                <VerdictChip verdict={r.liveness?.verdict} />
              </Cell>
              <Cell>{r.type}</Cell>
              <Cell>{r.project ?? "—"}</Cell>
              <Cell mono>{r.confidence.toFixed(2)}</Cell>
              <Cell>{truncate(r.content, 80)}</Cell>
            </Row>
          ))}
        </Table>
      )}
    </Section>
  );
}

function PrinciplesTab({ onOpen }: { onOpen: (id: number) => void }) {
  const [q, setQ] = useUrlState("q");
  const [offset, setOffset] = useUrlNumber("offset");
  const query = useQuery({
    queryKey: ["browser_principles", q, offset],
    queryFn: () =>
      api.get<{ rows: PrincipleRow[]; total: number }>(
        `/query/principles${api.qs({ q, limit: LIMIT, offset })}`,
      ),
    refetchInterval: 30000,
  });
  const { data, isLoading } = query;
  return (
    <Section
      title="Principles"
      right={
        <div className="flex items-center gap-3">
          <RefreshBar
            updatedAt={query.dataUpdatedAt}
            isFetching={query.isFetching}
            onRefresh={() => query.refetch()}
          />
          {data && <Pager offset={offset} limit={LIMIT} total={data.total} onPage={setOffset} />}
        </div>
      }
    >
      <div className="mb-3">
        <Input
          value={q}
          onChange={(v) => {
            setOffset(0);
            setQ(v);
          }}
          placeholder="search principles"
        />
      </div>
      {isLoading && <Skeleton />}
      {data && data.rows.length === 0 && !isLoading && (
        <TeachingEmpty title="No principles match">
          Principles are the highest-trust layer — verified patterns promoted from
          insights. Click one to see the claims that keep it alive and whether it
          compiled into governance.
        </TeachingEmpty>
      )}
      {data && data.rows.length > 0 && (
        <Table head={["id", "verdict", "project", "conf", "content"]}>
          {data.rows.map((r) => (
            <Row key={r.id} onClick={() => onOpen(r.id)}>
              <Cell mono>{r.id}</Cell>
              <Cell>
                <VerdictChip verdict={r.liveness?.verdict} />
              </Cell>
              <Cell>{r.project ?? "—"}</Cell>
              <Cell mono>{r.confidence.toFixed(2)}</Cell>
              <Cell>{truncate(r.content, 110)}</Cell>
            </Row>
          ))}
        </Table>
      )}
    </Section>
  );
}

export default function Browser() {
  const [tab, setTab] = useUrlState("tab", "insights");
  // The open item is stored as "<kind>:<id>" in the URL so the drawer deep-links.
  const [open, setOpen] = useUrlState("item");
  const parsed = open.includes(":")
    ? { kind: open.split(":")[0] as "insight" | "principle", id: Number(open.split(":")[1]) }
    : null;

  return (
    <div className="space-y-4">
      <ViewHeader
        id="browser"
        title="Browser"
        subtitle="The corpus — what it knows, and whether you can trust item X."
        about={
          <>
            Browse the memory itself: raw <b>insights</b> and the <b>principles</b>{" "}
            distilled from them. Click any row to open the <b>lineage drawer</b> — a
            vertical evidence timeline from the session that captured it, through the
            atomic claims it decomposed into and each verification verdict, up to the
            principle and the compiled governance rule. That chain is the product
            thesis made visible: trust is a traceable chain, not a number that only
            rises.
          </>
        }
      />
      <div className="flex items-center gap-2">
        <Btn tone={tab === "insights" ? "brand" : "default"} onClick={() => setTab("insights")}>
          Insights
        </Btn>
        <Btn
          tone={tab === "principles" ? "brand" : "default"}
          onClick={() => setTab("principles")}
        >
          Principles
        </Btn>
      </div>
      {tab === "insights" ? (
        <InsightsTab onOpen={(id) => setOpen(`insight:${id}`)} />
      ) : (
        <PrinciplesTab onOpen={(id) => setOpen(`principle:${id}`)} />
      )}
      {parsed && !Number.isNaN(parsed.id) && (
        <LineageDrawer kind={parsed.kind} id={parsed.id} onClose={() => setOpen("")} />
      )}
    </div>
  );
}
