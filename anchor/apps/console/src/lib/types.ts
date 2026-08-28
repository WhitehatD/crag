// Response shapes — mirror the daemon endpoints verified against live data.

export type Verdict =
  | "fresh"
  | "aging"
  | "unverified"
  | "revalidating"
  | "stale"
  | "axiomatic";

export interface Liveness {
  verdict: Verdict;
  grounded_at: string | null;
  age_days: number | null;
  volatility_class: string | null;
  grounding_due: boolean;
  falsifier: string;
}

export interface ClaimRow {
  id: number;
  text: string;
  predicate_class: string | null;
  verdict: Verdict | string;
  primary_entity: string | null;
  primary_entity_type: string | null;
  grounded_at: string | null;
  insight_parents: number;
  principle_parents: number;
}

export interface ClaimsResponse {
  ok: boolean;
  total: number;
  limit: number;
  offset: number;
  claims: ClaimRow[];
  error?: string;
}

export interface ClaimDetail {
  ok: boolean;
  claim: Record<string, unknown> & { id: number; text: string; verdict?: string };
  predicate_spec: unknown;
  entities: { entity: string; entity_type: string; canonical_entity_id: number | null }[];
  parents: {
    insights: { id: number; role: string; preview: string; project: string | null }[];
    principles: { id: number; role: string; preview: string; project: string | null }[];
  };
  // GET /claims/{id} carries no per-claim history; `claim.verdict` is the
  // liveness field.
  error?: string;
}

export interface Stats {
  requests_served: number;
  db_size_bytes: number;
  insight_counts: { active: number; total: number; principles: number };
  uptime_seconds: number;
}

export interface GroundStats {
  ok: boolean;
  queue_by_status: Record<string, number>;
  queue_failed_split?: Record<string, number>;
  oldest_pending_age_sec: number;
  jobs_done_last_24h: number;
  verdict_dist_last_24h: Record<string, number>;
  flagged_claims: { insights: number; principles: number };
  coverage_by_class: Record<string, number>;
  pass_rate_by_class: Record<string, number>;
}

export interface HealthCheck {
  ok: boolean;
  checks: { class: string; severity: string; status: string; detail: string }[];
  summary: string;
}

export interface DispositionEntry {
  id: number;
  source: string;
  project: string | null;
  payload: string;
  status: string;
  created_at: string;
  reason: string | null;
  lifecycle_action: string | null;
  tier: string;
  actor: string | null;
  deadline: string | null;
  disposition: string | null;
}

export interface DispositionListResponse {
  ok: boolean;
  count: number;
  by_tier: Record<string, number>;
  entries: DispositionEntry[];
}

export interface GroundJob {
  id: number;
  claim_kind: string;
  claim_id: number;
  job_type: string;
  status: string;
  attempts: number;
  enqueued_at: string;
  started_at: string | null;
  finished_at: string | null;
  last_error: string;
}

// `liveness` is typed optional, not required: live /query/insights and
// /query/principles have never included this key (confirmed 2026-08-28,
// same audit that found the /projects crash). Every consumer already reads
// it defensively (`r.liveness?.verdict`), so this was a type-only lie with
// no runtime consequence — but marking it required told a future caller it
// could rely on presence when it never has been.
export interface InsightRow {
  id: number;
  content: string;
  type: string;
  tags: string | null;
  project: string | null;
  confidence: number;
  created_at: string;
  recall_count: number;
  liveness?: Liveness;
}

export interface PrincipleRow {
  id: number;
  content: string;
  project: string | null;
  confidence: number;
  created_at: string;
  updated_at: string;
  liveness?: Liveness;
}

export interface CostReport {
  totals: {
    sessions: number;
    total_in: number;
    total_out: number;
    total_wall_sec: number;
  };
  by_project: {
    project: string;
    sessions: number;
    tokens_in: number;
    tokens_out: number;
  }[];
  trend: { day: string; tokens_in: number; tokens_out: number; sessions: number }[];
}

export interface Slo {
  ok: boolean;
  slis: {
    name: string;
    value: number;
    target?: number;
    unit?: string;
    status?: string;
  }[];
}

// --- v3 read-model shapes (aggregates.py) -----------------------------------

// /overview reports verification{different,confirmed,unresolved} and
// red_list rather than a single smoothed trust score — THE-LOOP has no
// verdict, so there is no pass rate; a `different` check is named, never
// averaged away. Fixed 2026-08-28: this interface described a pass_rate/
// passing/failing/unchecked shape the daemon stopped returning when
// aggregates.py moved to THE-LOOP's model (see the identical fix in
// src/commands/status.js) — every field here was silently reading
// undefined. See anchor/apps/daemon/aggregates.py.
export interface Overview {
  ok: boolean;
  verification: { different: number; confirmed: number; unresolved: number };
  counts: { insights: number; principles: number; checks: number };
  red_list: { size: number };
  today: { captured: number; verified: number; promoted: number };
  last_check_at: string | null;
  health: { daemon: string };
  generated_at: string;
}

// CORRECTED 2026-08-28 (verification caught the first pass wrong): GET
// /projects is NOT missing — it is live, mounted from aggregates.py:956
// (build_projects), just not a literal string in engine_daemon.py, which is
// where the first grep looked and found nothing. The real response shape is
// {project, is_global, insights, principles, checks, different, confirmed}
// (aggregates.py:400-405) — already in THE-LOOP's vocabulary; this type was
// simply never updated to match, so ProjectCard below was reading
// `.assertions`/`.pass_rate`/`.failing` off a response that never carried
// them, throwing an uncaught TypeError on the first real row (no
// ErrorBoundary in this app), crashing the Memory page on real data.
export interface ProjectRow {
  project: string;
  is_global: boolean;
  insights: number;
  principles: number;
  checks: number;
  different: number;
  confirmed: number;
}

export interface ProjectsResponse {
  ok: boolean;
  projects: ProjectRow[];
  global: ProjectRow | null;
}

export interface InboxItem {
  id: string;
  kind: string;
  title: string;
  why: string;
  evidence: Record<string, unknown>;
  actions: string[];
  created_at: string | null;
  deadline: string | null;
}

export interface InboxResponse {
  ok: boolean;
  items: InboxItem[];
  total: number;
}

// CORRECTED 2026-08-28 (follow-up to the /projects crash in 55c3502 — same
// bug class, found by that fix's own verification pass): the live /rules
// endpoint has never returned `fresh_fraction` or `claims_summary` with
// fresh/stale/axiomatic/unverified/revalidating/aging keys — that was the
// v3 claim-decomposition layer's vocabulary, and claim_layer.py was deleted
// outright (commit cff8909, "the last of the v3 claim lineage"), not just
// renamed. There is no fraction to recover in that sense. The real shape
// (anchor/apps/daemon/aggregates.py) is `checks_summary: {claim_health,
// total, different, confirmed, unresolved}` — THE-LOOP's vocabulary, not a
// percentage. `claim_health` itself is real and was already read correctly.
export interface RuleRow {
  principle_id: number;
  text: string;
  confidence: number;
  project: string | null;
  tags: string | null;
  claim_health: string;
  checks_summary: {
    claim_health: string;
    total: number;
    different: number;
    confirmed: number;
    unresolved: number;
  };
  stale: boolean;
}

export interface RulesResponse {
  ok: boolean;
  rules: RuleRow[];
}

// build_lineage emits flat claims with no per-claim history sub-leg; `verdict`
// carries liveness.
export interface LineageClaim {
  id: number;
  text: string;
  predicate_class: string | null;
  role: string | null;
  weight: number | null;
  verdict: string;
}

export interface LineageResponse {
  ok: boolean;
  error?: string;
  kind: string;
  id: number;
  item: Record<string, unknown> & { id: number; content?: string; project?: string | null };
  session:
    | (Record<string, unknown> & { session_uuid?: string; date?: string; accomplished?: string })
    | null;
  claims: LineageClaim[];
  principle: (Record<string, unknown> & { id: number; content: string }) | null;
  // CORRECTED 2026-08-28 (same dead-contract bug class, see RuleRow above):
  // fresh_fraction was never real here either — compiled_rule carries the
  // same checks_summary shape as RuleRow.
  compiled_rule:
    | {
        principle_id: number;
        claim_health: string | null;
        checks_summary: { claim_health: string; total: number; different: number; confirmed: number; unresolved: number };
        stale: boolean;
      }
    | null;
  gaps: string[];
}

// CORRECTED 2026-08-28 (same dead-contract bug class as the /projects crash
// in 55c3502): the live /systems endpoint has never returned
// `assertion_sweep` at all — the real key is `checks`, and its outcome
// breakdown is THE-LOOP's six states (state_24h: {baseline, different,
// gone, not_on_this_machine, same}), never `outcome_24h`/"pass"/"fail".
export interface SystemsResponse {
  ok: boolean;
  generated_at: string;
  checks: {
    available: boolean;
    runs_24h: number;
    state_24h: Record<string, number>;
    red_count: number;
  };
  embedding: { available: boolean; insights_missing: number; principles_missing: number };
  capture: { available: boolean; pending_by_tier: Record<string, number>; pending_total: number };
}

// Journal events from /events/since: {type, ts, ...payload} where payload
// commonly carries id/project/preview (insight_saved) or pair ids (arena).
export interface EngineEvent {
  type?: string;
  ts?: string;
  id?: number;
  project?: string;
  preview?: string;
  summary?: string;
  [k: string]: unknown;
}
