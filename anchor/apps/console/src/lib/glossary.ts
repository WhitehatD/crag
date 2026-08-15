// GLOSSARY — the single source of truth for every plain-language definition
// surfaced anywhere in the console: chip tooltips, the "About this view" panels,
// the Glossary drawer's term list, and empty-state copy. One constant so a term
// never drifts between two places it appears.

export interface Term {
  term: string;
  short: string; // one sentence — used for chip tooltips
  long?: string; // optional extra context — used in the Glossary drawer
}

// Check kinds — how an assertion is verified. Six mechanical kinds the
// executor decides on its own, for free, forever, plus one LLM-judged kind
// for claims with no mechanical probe.
export const PREDICATE_CLASSES: Record<string, Term> = {
  file_contains: {
    term: "file_contains",
    short: "A pattern must (or must not) appear in a file.",
    long: "The cheapest, most literal check: read a file, search for a substring or regex, compare against the expected presence/absence.",
  },
  config_key: {
    term: "config_key",
    short: "A key in a config file must exist, be absent, equal, or match a value.",
  },
  port: {
    term: "port",
    short: "A TCP port on a host must be open or closed.",
  },
  http: {
    term: "http",
    short: "A GET request must return an expected status code / body match.",
  },
  git_history: {
    term: "git_history",
    short: "A commit log or a file's content at a given revision must match.",
  },
  command_output: {
    term: "command_output",
    short: "A read-only command's stdout must match an expected pattern.",
    long: "No shell, argv only, read-only binaries — an output criterion is required because a bare exit-0 proves nothing.",
  },
  judged: {
    term: "judged",
    short: "Verified by an LLM judging meaning — no mechanical probe exists.",
    long: "A judged claim is a judgement call: an LLM reads the claim and the supplied evidence and returns a verdict. Only run with a model key; stored either way.",
  },
};

// Assertion states — whether a claim's checks currently pass.
export const VERDICTS: Record<string, Term> = {
  passing: {
    term: "passing",
    short: "Every check on this claim passed the last time it ran.",
  },
  failing: {
    term: "failing",
    short: "At least one check on this claim failed the last time it ran — do not trust without re-verifying.",
  },
  unchecked: {
    term: "unchecked",
    short: "Has checks, but none has run yet — no evidence for or against.",
  },
  "no-check": {
    term: "no-check",
    short: "Carries no assertions at all — a claim asserted but never given a way to prove itself.",
  },
};

// Disposition tiers — who is allowed to accept a captured proposal.
export const TIERS: Record<string, Term> = {
  t0: {
    term: "T0 — auto",
    short: "Low-risk: the engine accepts it automatically, no human needed.",
  },
  t1: {
    term: "T1 — agent",
    short: "An agent with a granted capability may accept it.",
  },
  t2: {
    term: "T2 — human",
    short: "High-stakes: requires explicit human approval to accept.",
  },
};

// Disposition / proposal statuses.
export const STATUSES: Record<string, Term> = {
  pending: { term: "pending", short: "Awaiting triage — not yet accepted or rejected." },
  accepted: { term: "accepted", short: "Promoted from staging into the corpus as an insight." },
  rejected: { term: "rejected", short: "Dropped — kept only as a memory-only record." },
  deferred: { term: "deferred", short: "Left pending on purpose, to revisit later." },
};

// The loop stages, in order — used by the Glossary drawer diagram and each
// view's "About this view" panel.
export interface LoopStage {
  key: string;
  title: string;
  blurb: string;
  view: string; // the console route that fronts this stage
}

export const LOOP_STAGES: LoopStage[] = [
  {
    key: "capture",
    title: "Capture",
    blurb:
      "Agent failures and lessons are captured into a staging area the moment they happen.",
    view: "/needs-you",
  },
  {
    key: "disposition",
    title: "Disposition",
    blurb:
      "The triage engine sorts each captured item into a tier — T0 auto, T1 agent, T2 human — and routes it accordingly.",
    view: "/needs-you",
  },
  {
    key: "insight",
    title: "Insight",
    blurb:
      "Accepted items become insights: raw, confidence-scored memory the engine can recall.",
    view: "/browser",
  },
  {
    key: "claim",
    title: "Claim",
    blurb:
      "Each insight carries assertions — the checks that actually exist, authored in-band by the agent that saved it.",
    view: "/browser",
  },
  {
    key: "verification",
    title: "Verification",
    blurb:
      "Assertions are re-run against live reality, on save, on recall, and continuously in the background. State: passing, failing, unchecked, no-check.",
    view: "/browser",
  },
  {
    key: "principle",
    title: "Principle",
    blurb:
      "Verified recurring patterns are promoted to principles — the highest-trust layer, with their own confidence lifecycle.",
    view: "/rules",
  },
  {
    key: "distill",
    title: "Distill",
    blurb:
      "Compile-eligible principles (all core claims passing) are distilled by crag into enforced governance rules.",
    view: "/rules",
  },
];

// Flat lookup used by chips: pass a raw token, get its Term (or undefined).
export function lookupTerm(token: string): Term | undefined {
  const t = token.toLowerCase();
  return (
    PREDICATE_CLASSES[token] ??
    PREDICATE_CLASSES[token.toUpperCase()] ??
    VERDICTS[t] ??
    TIERS[t] ??
    STATUSES[t]
  );
}

// The trust statement, stated once — shown in the Glossary drawer footer.
export const TRUST_STATEMENT =
  "Trust is how recently a claim was re-verified against reality — not a number that only rises.";
