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
  grounding_history: {
    ts: string;
    job_type: string;
    verdict: string | null;
    reasoning: string | null;
    evidence: string | null;
    lane: string | null;
    recipe_version: number | null;
  }[];
  error?: string;
}

export interface ClaimSide {
  id: number;
  text: string;
  predicate_class: string | null;
  verdict: string;
  primary_entity: string | null;
}

export interface ContradictionPair {
  id: number;
  status: string;
  reason: string | null;
  score: number | null;
  detected_at: string;
  resolved_at: string | null;
  shared_entity: string | null;
  claim_a: ClaimSide | null;
  claim_b: ClaimSide | null;
}

export interface ContradictionsResponse {
  ok: boolean;
  total: number;
  pairs: ContradictionPair[];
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

export interface InsightRow {
  id: number;
  content: string;
  type: string;
  tags: string | null;
  project: string | null;
  confidence: number;
  created_at: string;
  recall_count: number;
  suspect_of: number | null;
  liveness: Liveness;
}

export interface PrincipleRow {
  id: number;
  content: string;
  project: string | null;
  confidence: number;
  created_at: string;
  updated_at: string;
  liveness: Liveness;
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

// THE-LOOP v2 (2026-08-03): /overview dropped trust_score/needs_you in favor
// of verification{pass_rate,...}/red_list — a failing assertion is named, not
// smoothed into a score. See anchor/apps/daemon/aggregates.py.
export interface Overview {
  ok: boolean;
  verification: { pass_rate: number | null; passing: number; failing: number; unchecked: number };
  counts: { insights: number; principles: number; assertions: number };
  red_list: { size: number };
  today: { captured: number; verified: number; promoted: number };
  last_check_at: string | null;
  health: { daemon: string };
  generated_at: string;
}

export interface ProjectRow {
  project: string;
  is_global: boolean;
  insights: number;
  principles: number;
  assertions: number;
  passing: number;
  failing: number;
  pass_rate: number | null;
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

export interface RuleRow {
  principle_id: number;
  text: string;
  confidence: number;
  project: string | null;
  tags: string | null;
  claim_health: string;
  fresh_fraction: number | null;
  claims_summary: {
    total: number;
    fresh: number;
    stale: number;
    axiomatic: number;
    unverified: number;
    revalidating: number;
    aging: number;
  } | null;
  stale: boolean;
}

export interface RulesResponse {
  ok: boolean;
  rules: RuleRow[];
}

export interface LineageGrounding {
  ts: string;
  job_type: string;
  verdict: string | null;
  reasoning: string | null;
  evidence: string | null;
  lane: string | null;
  recipe_version: number | null;
}

export interface LineageClaim {
  id: number;
  text: string;
  predicate_class: string | null;
  role: string | null;
  weight: number | null;
  verdict: string;
  grounding: LineageGrounding[];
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
  compiled_rule:
    | { principle_id: number; claim_health: string | null; fresh_fraction: number | null; stale: boolean }
    | null;
  gaps: string[];
}

export interface SystemsResponse {
  ok: boolean;
  generated_at: string;
  grounding_queue: {
    available: boolean;
    by_status: Record<string, number>;
    oldest_pending_age_sec: number | null;
  };
  grounding_throughput: {
    available: boolean;
    jobs_24h: number;
    verdict_24h: Record<string, number>;
  };
  embedding: { available: boolean; insights_missing: number; principles_missing: number };
  capture: { available: boolean; pending_by_tier: Record<string, number>; pending_total: number };
  contradictions: { available: boolean; open: number };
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
