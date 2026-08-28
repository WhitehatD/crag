import { useQuery } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { api } from "../lib/api";
import {
  Section,
  StatCard,
  Chip,
  RefreshBar,
} from "../components/primitives";
import { ViewHeader, TeachingEmpty, Skeleton } from "../components/explain";
import type { Overview, ProjectsResponse, ProjectRow } from "../lib/types";

// Memory — the v3 cockpit. One decision: "is my memory healthy, and where is it
// not." Everything renders from the shipped read-model: /overview (pass-rate
// hero, counts, today, red list) + /projects (per-project + machine-global
// breakdown). Zero fake data; a fresh install shows teaching empties, never
// blank panels. Pass rate is the health signal, not a single smoothed trust
// score.

function pct(v: number | null | undefined): string {
  if (v === null || v === undefined) return "—";
  return `${Math.round(v * 100)}%`;
}

// A slim horizontal bar for a scope's assertion pass rate. Still used by
// ProjectCard below (see the /projects 404 note in lib/types.ts — left
// as-is pending that separate decision, not reused by the hero anymore).
function TrustBar({ value }: { value: number | null }) {
  const v = value ?? 0;
  const tone =
    v >= 0.6 ? "var(--color-brand)" : v >= 0.3 ? "var(--color-amber)" : "var(--color-red)";
  return (
    <div className="h-1.5 w-full overflow-hidden rounded-full bg-[var(--color-surface-2)]">
      <div
        className="h-full rounded-full transition-all"
        style={{ width: `${Math.max(2, Math.min(100, v * 100))}%`, background: value === null ? "var(--color-border)" : tone }}
      />
    </div>
  );
}

// THE-LOOP has no verdict, so there is no ratio to color like a pass rate —
// `different` is either 0 (all clear) or a count worth naming. Same two-tone
// logic crag status uses on the CLI side (fmtDifferent in status.js).
function differentColor(n: number): string {
  return n > 0 ? "var(--color-red)" : "var(--color-brand)";
}

function ProjectCard({ p }: { p: ProjectRow }) {
  const corpus = p.insights + p.principles;
  return (
    <div className="flex flex-col gap-2 rounded-[12px] border border-[var(--color-border)] bg-[var(--color-surface)] px-4 py-3">
      <div className="flex items-center gap-2">
        <span className="truncate text-[13px] font-medium text-[var(--color-text)]">
          {p.is_global ? "machine-global" : p.project}
        </span>
        {p.is_global && (
          <Chip fg="#22d3ee" title="Insights and rules not scoped to any project — the universal layer.">
            universal
          </Chip>
        )}
        <span className="num ml-auto text-[13px]" style={{ color: trustColor(p.pass_rate) }}>
          {pct(p.pass_rate)}
        </span>
      </div>
      <TrustBar value={p.pass_rate} />
      <div className="num flex flex-wrap gap-x-3 gap-y-0.5 text-[11px] text-[var(--color-muted)]">
        <span>{p.insights.toLocaleString()} insights</span>
        <span>{p.principles.toLocaleString()} principles</span>
        <span>{p.assertions.toLocaleString()} assertions</span>
        {p.failing > 0 && <span className="text-[var(--color-red)]">{p.failing.toLocaleString()} failing</span>}
        <span className="opacity-70">{corpus.toLocaleString()} corpus</span>
      </div>
    </div>
  );
}

function trustColor(v: number | null): string {
  if (v === null) return "var(--color-muted)";
  if (v >= 0.6) return "var(--color-brand)";
  if (v >= 0.3) return "var(--color-amber)";
  return "var(--color-red)";
}

export default function Memory() {
  const overview = useQuery({
    queryKey: ["overview"],
    queryFn: () => api.get<Overview>("/overview"),
    refetchInterval: 15000,
  });
  const projects = useQuery({
    queryKey: ["projects"],
    queryFn: () => api.get<ProjectsResponse>("/projects"),
    refetchInterval: 30000,
  });

  // Health is reported as pass rate + red list, not a single trust score.
  const verification = overview.data?.verification;
  const counts = overview.data?.counts;
  const today = overview.data?.today;
  const redListSize = overview.data?.red_list.size ?? 0;

  return (
    <div className="space-y-5">
      <ViewHeader
        id="memory"
        title="Memory"
        subtitle="The cockpit — is my memory healthy, and where is it not."
        right={
          <RefreshBar
            updatedAt={overview.dataUpdatedAt}
            isFetching={overview.isFetching}
            onRefresh={() => {
              overview.refetch();
              projects.refetch();
            }}
          />
        }
        about={
          <>
            THE-LOOP has no verdict — a check records a reply and diffs it
            against the last one IN THE SAME LANE; there is no pass/fail to
            average into a rate (see docs/THE-LOOP.md). <b>Different</b> is
            the one count worth a look: checks whose reply changed since last
            time, named in the red list below, never smoothed into a score.
            Below it, the corpus counts and today's loop activity; then a
            per-project breakdown so you can see <i>where</i> memory is
            strong and where it has drifted. The<b> machine-global</b> row is
            the universal layer — insights and rules not scoped to any single
            project.
          </>
        }
      />

      {/* Different-count hero — big, calm, the one number. */}
      <Section title="Checks">
        {overview.isLoading ? (
          <Skeleton rows={2} />
        ) : (
          <div className="flex flex-col gap-4 sm:flex-row sm:items-end sm:justify-between">
            <div>
              <div
                className="num text-6xl leading-none tracking-tight"
                style={{ color: differentColor(verification?.different ?? 0) }}
              >
                {(verification?.different ?? 0).toLocaleString()}
              </div>
              <div className="mt-2 num text-[12px] text-[var(--color-muted)]">
                different, of{" "}
                {(verification?.confirmed ?? 0).toLocaleString()} confirmed /{" "}
                {(verification?.unresolved ?? 0).toLocaleString()} unresolved
              </div>
              {redListSize > 0 && (
                <div className="mt-1 text-[12px] text-[var(--color-red)]">
                  {redListSize.toLocaleString()} check(s) answering different — see the red list.
                </div>
              )}
            </div>
            <div className="grid grid-cols-3 gap-3 sm:w-auto">
              <StatCard
                label="Insights"
                value={(counts?.insights ?? 0).toLocaleString()}
              />
              <StatCard
                label="Principles"
                value={(counts?.principles ?? 0).toLocaleString()}
              />
              <StatCard label="Checks" value={(counts?.checks ?? 0).toLocaleString()} />
            </div>
          </div>
        )}
      </Section>

      {/* Today strip + needs-you card. */}
      <div className="grid grid-cols-1 gap-3 md:grid-cols-4">
        <StatCard
          label="Captured today"
          value={(today?.captured ?? 0).toLocaleString()}
          hint="Items captured into the staging queue since local midnight."
        />
        <StatCard
          label="Verified today"
          value={(today?.verified ?? 0).toLocaleString()}
          tone="brand"
          hint="Claims that grounded to a pass verdict today."
        />
        <StatCard
          label="Promoted today"
          value={(today?.promoted ?? 0).toLocaleString()}
          tone="brand"
          hint="Insights promoted into principles today."
        />
        <Link to="/needs-you" className="block h-full outline-none">
          <div
            className="flex h-full flex-col rounded-[12px] border px-4 py-3 transition-colors hover:border-[var(--color-focus)]"
            style={{
              borderColor: redListSize > 0 ? "var(--color-amber)" : "var(--color-border)",
            }}
          >
            <div className="flex items-center gap-1.5">
              <span className="text-[11px] uppercase tracking-wide text-[var(--color-muted)]">
                Red list
              </span>
              <span className="ml-auto text-[var(--color-muted)] opacity-60" aria-hidden>
                ↗
              </span>
            </div>
            <div
              className="num mt-1 text-2xl leading-none"
              style={{ color: redListSize > 0 ? "var(--color-amber)" : "var(--color-brand)" }}
            >
              {redListSize.toLocaleString()}
            </div>
            <div className="mt-1 text-[11px] text-[var(--color-muted)]">
              {redListSize > 0 ? "failing assertions awaiting review" : "nothing failing"}
            </div>
          </div>
        </Link>
      </div>

      {/* Per-project breakdown + machine-global. */}
      <Section title="By project">
        {projects.isLoading ? (
          <Skeleton rows={4} />
        ) : (projects.data?.projects.length ?? 0) === 0 && !projects.data?.global ? (
          <TeachingEmpty title="No projects yet">
            Once the engine captures its first insights, each project scope appears
            here with its own pass rate and corpus counts. The machine-global row
            holds anything not scoped to a project.
          </TeachingEmpty>
        ) : (
          <div className="space-y-4">
            {projects.data?.global && (
              <div>
                <div className="mb-2 text-[11px] uppercase tracking-wide text-[var(--color-muted)]">
                  Universal layer
                </div>
                <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3">
                  <ProjectCard p={projects.data.global} />
                </div>
              </div>
            )}
            {(projects.data?.projects.length ?? 0) > 0 && (
              <div>
                <div className="mb-2 text-[11px] uppercase tracking-wide text-[var(--color-muted)]">
                  Projects
                </div>
                <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3">
                  {projects.data?.projects.map((p) => (
                    <ProjectCard key={p.project} p={p} />
                  ))}
                </div>
              </div>
            )}
          </div>
        )}
      </Section>
    </div>
  );
}
