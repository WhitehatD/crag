import { useQuery } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { api } from "../lib/api";
import { useUrlState, useUrlNumber } from "../lib/urlstate";
import {
  Section,
  Table,
  Row,
  Cell,
  ClassChip,
  VerdictChip,
  Chip,
  Drawer,
  Input,
  Select,
  Pager,
  Empty,
  RefreshBar,
  truncate,
  ageOf,
} from "../components/primitives";
import {
  ViewHeader,
  TeachingEmpty,
  Skeleton,
} from "../components/explain";
import type {
  ClaimsResponse,
  ClaimDetail,
} from "../lib/types";

const CLASS_OPTS = [
  { value: "", label: "all classes" },
  { value: "P1", label: "P1 mechanical" },
  { value: "P2", label: "P2 documentary" },
  { value: "P3", label: "P3 temporal" },
  { value: "P4", label: "P4 semantic" },
  { value: "P5", label: "P5 axiomatic" },
];
const VERDICT_OPTS = [
  { value: "", label: "all verdicts" },
  { value: "fresh", label: "fresh" },
  { value: "aging", label: "aging" },
  { value: "unverified", label: "unverified" },
  { value: "revalidating", label: "revalidating" },
  { value: "stale", label: "stale" },
  { value: "axiomatic", label: "axiomatic" },
];

const LIMIT = 50;

function ClaimDrawer({ id, onClose }: { id: number; onClose: () => void }) {
  const navigate = useNavigate();
  const { data, isLoading } = useQuery({
    queryKey: ["claim", id],
    queryFn: () => api.get<ClaimDetail>(`/claims/${id}`),
  });
  // A parent chip navigates to Corpus filtered to that insight/principle id —
  // click-through from a claim up to the memory it came from.
  const openParent = (kind: "insights" | "principles", pid: number) =>
    navigate({
      to: "/corpus",
      search: (prev: Record<string, string | number | undefined>) => ({
        ...prev,
        tab: kind === "principles" ? "principles" : "insights",
        q: String(pid),
      }),
    });

  return (
    <Drawer open onClose={onClose} title={<span className="num">claim #{id}</span>}>
      {isLoading && <Skeleton rows={4} />}
      {data?.ok && (
        <div className="space-y-4">
          <div className="flex items-center gap-2">
            <ClassChip pclass={(data.claim.predicate_class as string) ?? null} />
            <VerdictChip verdict={(data.claim.verdict as string) ?? "unverified"} />
            {(data.claim.primary_entity as string) && (
              <Chip>{data.claim.primary_entity as string}</Chip>
            )}
          </div>
          <p className="text-[13px] leading-relaxed">{data.claim.text as string}</p>

          {data.predicate_spec != null && (
            <div>
              <div className="mb-1 text-[11px] uppercase tracking-wide text-[var(--color-muted)]">
                predicate spec — the executable falsifier for this claim
              </div>
              <pre className="num overflow-auto rounded-[7px] border border-[var(--color-border)] bg-[var(--color-bg)] p-3 text-[12px]">
                {JSON.stringify(data.predicate_spec, null, 2)}
              </pre>
            </div>
          )}

          {(data.entities?.length ?? 0) > 0 && (
            <div>
              <div className="mb-1 text-[11px] uppercase tracking-wide text-[var(--color-muted)]">
                entities
              </div>
              <div className="flex flex-wrap gap-1.5">
                {(data.entities ?? []).map((e, i) => (
                  <Chip key={i} title={e.entity_type}>
                    {e.entity}
                    <span className="ml-1 text-[var(--color-muted)]">
                      {e.entity_type}
                    </span>
                  </Chip>
                ))}
              </div>
            </div>
          )}

          <div>
            <div className="mb-1 text-[11px] uppercase tracking-wide text-[var(--color-muted)]">
              parents — the memory this claim was decomposed from
            </div>
            {(data.parents?.insights?.length ?? 0) === 0 &&
            (data.parents?.principles?.length ?? 0) === 0 ? (
              <div className="text-[12px] text-[var(--color-muted)]">
                orphan claim — no parent insight or principle
              </div>
            ) : (
              <ul className="space-y-1.5">
                {(data.parents?.insights ?? []).map((p) => (
                  <li key={`i${p.id}`} className="text-[12px]">
                    <button onClick={() => openParent("insights", p.id)}>
                      <Chip>insight #{p.id} ↗</Chip>
                    </button>{" "}
                    <span className="text-[var(--color-muted)]">{p.role}</span>{" "}
                    {truncate(p.preview ?? "", 100)}
                  </li>
                ))}
                {(data.parents?.principles ?? []).map((p) => (
                  <li key={`p${p.id}`} className="text-[12px]">
                    <button onClick={() => openParent("principles", p.id)}>
                      <Chip fg="#22d3ee">principle #{p.id} ↗</Chip>
                    </button>{" "}
                    <span className="text-[var(--color-muted)]">{p.role}</span>{" "}
                    {truncate(p.preview ?? "", 100)}
                  </li>
                ))}
              </ul>
            )}
          </div>

          <div>
            <div className="mb-1 text-[11px] uppercase tracking-wide text-[var(--color-muted)]">
              grounding history — every time this claim was checked against reality
            </div>
            {(data.grounding_history?.length ?? 0) === 0 ? (
              <div className="text-[12px] text-[var(--color-muted)]">
                no grounding runs yet — this claim is unverified
              </div>
            ) : (
              <ul className="space-y-2">
                {(data.grounding_history ?? []).map((h, i) => (
                  <li
                    key={i}
                    className="rounded-[7px] border border-[var(--color-border)] p-2 text-[12px]"
                  >
                    <div className="flex items-center gap-2">
                      <span className="num text-[var(--color-muted)]">
                        {ageOf(h.ts)}
                      </span>
                      <Chip>{h.job_type}</Chip>
                      {h.verdict && (
                        <VerdictChip
                          verdict={
                            h.verdict === "pass"
                              ? "fresh"
                              : h.verdict === "fail"
                                ? "stale"
                                : "unverified"
                          }
                        />
                      )}
                    </div>
                    {h.reasoning && (
                      <div className="mt-1 text-[var(--color-muted)]">
                        {truncate(h.reasoning, 200)}
                      </div>
                    )}
                  </li>
                ))}
              </ul>
            )}
          </div>
        </div>
      )}
      {data && !data.ok && (
        <div className="text-[var(--color-red)]">{data.error}</div>
      )}
    </Drawer>
  );
}

function ClaimsTab() {
  const [pclass, setPclass] = useUrlState("predicate_class");
  const [verdict, setVerdict] = useUrlState("verdict");
  const [entity, setEntity] = useUrlState("entity");
  const [project, setProject] = useUrlState("project");
  const [q, setQ] = useUrlState("q");
  const [offset, setOffset] = useUrlNumber("offset");
  const [openId, setOpenId] = useUrlNumber("claim", -1);

  const query = useQuery({
    queryKey: ["claims", pclass, verdict, entity, project, q, offset],
    queryFn: () =>
      api.get<ClaimsResponse>(
        `/claims${api.qs({
          predicate_class: pclass,
          verdict,
          entity,
          project,
          q,
          limit: LIMIT,
          offset,
        })}`,
      ),
    refetchInterval: 15000,
  });
  const { data, isLoading, error } = query;

  const resetPage =
    (setter: (v: string) => void) =>
    (v: string) => {
      setOffset(0);
      setter(v);
    };

  return (
    <Section
      title="Claims"
      right={
        <div className="flex items-center gap-3">
          <RefreshBar
            updatedAt={query.dataUpdatedAt}
            isFetching={query.isFetching}
            onRefresh={() => query.refetch()}
          />
          {data && (
            <Pager offset={offset} limit={LIMIT} total={data.total} onPage={setOffset} />
          )}
        </div>
      }
    >
      <div className="mb-3 flex flex-wrap items-center gap-2">
        <Select value={pclass} onChange={resetPage(setPclass)} options={CLASS_OPTS} />
        <Select value={verdict} onChange={resetPage(setVerdict)} options={VERDICT_OPTS} />
        <Input value={entity} onChange={resetPage(setEntity)} placeholder="entity" />
        <Input value={q} onChange={resetPage(setQ)} placeholder="search text" />
        {project && (
          <button onClick={() => resetPage(setProject)("")}>
            <Chip fg="#22d3ee">project: {project} ✕</Chip>
          </button>
        )}
      </div>

      {isLoading && <Skeleton />}
      {error && <Empty label={`error: ${(error as Error).message}`} />}
      {data && data.claims.length === 0 && !isLoading && (
        <TeachingEmpty title="No claims match">
          Claims are atomic, machine-checkable statements decomposed from insights.
          None match these filters — widen the class or verdict, or clear the
          entity/text search. Claims appear here once insights in the Corpus are
          decomposed and classified.
        </TeachingEmpty>
      )}
      {data && data.claims.length > 0 && (
        <Table head={["id", "class", "verdict", "claim", "entity", "parents", "grounded"]}>
          {data.claims.map((c) => (
            <Row key={c.id} onClick={() => setOpenId(c.id)}>
              <Cell mono>{c.id}</Cell>
              <Cell>
                <ClassChip pclass={c.predicate_class} />
              </Cell>
              <Cell>
                <VerdictChip verdict={c.verdict} />
              </Cell>
              <Cell>{truncate(c.text, 88)}</Cell>
              <Cell>
                {c.primary_entity ? (
                  <Chip title={c.primary_entity_type ?? ""}>{c.primary_entity}</Chip>
                ) : (
                  <span className="text-[var(--color-muted)]">—</span>
                )}
              </Cell>
              <Cell mono>
                {c.insight_parents}i / {c.principle_parents}p
              </Cell>
              <Cell mono>{ageOf(c.grounded_at)}</Cell>
            </Row>
          ))}
        </Table>
      )}
      {openId >= 0 && <ClaimDrawer id={openId} onClose={() => setOpenId(-1)} />}
    </Section>
  );
}

export default function Claims() {
  return (
    <div className="space-y-4">
      <ViewHeader
        id="claims"
        title="Claims"
        subtitle="Atomic, machine-checkable statements decomposed from insights."
        about={
          <>
            Every insight is broken into <b>claims</b> — the smallest unit the
            engine can verify. Each carries a predicate class: <b>P1</b> mechanical
            (shell probe), <b>P2</b> documentary (source anchor), <b>P3</b>{" "}
            temporal, <b>P4</b> semantic (LLM judgement), <b>P5</b> axiomatic
            (never probed). A claim's <b>verdict</b> is its liveness after
            grounding. Click any row for its predicate, entities, parent memory,
            and full grounding history.
          </>
        }
      />
      <ClaimsTab />
    </div>
  );
}
