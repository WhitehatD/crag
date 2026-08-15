import {
  createRootRoute,
  createRoute,
  createRouter,
  lazyRouteComponent,
  redirect,
} from "@tanstack/react-router";
import { RootLayout } from "./root";

// Permissive root search: preserve every query key across navigation so
// ?embed=1 and ?glossary=1 survive client-side route changes, and per-view
// filter params (predicate_class, verdict, tab, offset, …) round-trip through
// the URL for shareable deep links.
type RootSearch = Record<string, string | number | undefined>;

const rootRoute = createRootRoute({
  component: RootLayout,
  validateSearch: (search: Record<string, unknown>): RootSearch => {
    const out: RootSearch = {};
    for (const [k, v] of Object.entries(search)) {
      if (v === undefined || v === null || v === "") continue;
      out[k] = typeof v === "number" ? v : String(v);
    }
    return out;
  },
});

// Each view is lazy-loaded so the initial payload only carries the shell + the
// landing route. Keeps the gzip budget honest.
//
// v2's Loop (/), Claims (/claims), Review (/review), and Corpus (/corpus)
// routes are gone: v3 supersedes each — Memory's overview panel covers Loop,
// Needs You unifies Review's disposition queue, Browser is the corpus
// browser AND renders claim lineage inline (session -> insight -> claim ->
// verdict), so a dedicated Claims list is redundant. Sessions has no v3
// equivalent (cost/SLO/session-diary browsing, not insight/claim/rule
// health) — kept and wired into the v3 nav below instead of dropped.
const sessionsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/sessions",
  component: lazyRouteComponent(() => import("./routes/Sessions")),
});

// / has no page of its own — Memory is the v3 landing surface. A bare
// redirect (not a component) keeps old bookmarks/deep-links to / working.
const indexRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/",
  beforeLoad: () => {
    throw redirect({ to: "/memory" });
  },
});

// Infra — the ops overlay's page shell. The route lives in the public console
// (harmless, empty on the public engine); the private ops daemon's /infra/*
// endpoints populate it only where they exist. See aggregates.py CORE_MODULES
// + V3_MODULES, and ops/anchor/ops_infra.py.
const infraRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/infra",
  component: lazyRouteComponent(() => import("./routes/Infra")),
});

// --- Console v3 surfaces ------------------------------------------------
// The default nav: Memory, Needs You, Browser, Rules, Systems.
const memoryRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/memory",
  component: lazyRouteComponent(() => import("./routes/Memory")),
});

const needsYouRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/needs-you",
  component: lazyRouteComponent(() => import("./routes/NeedsYou")),
});

const browserRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/browser",
  component: lazyRouteComponent(() => import("./routes/Browser")),
});

const rulesRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/rules",
  component: lazyRouteComponent(() => import("./routes/Rules")),
});

const systemsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/systems",
  component: lazyRouteComponent(() => import("./routes/Systems")),
});

const routeTree = rootRoute.addChildren([
  indexRoute,
  sessionsRoute,
  infraRoute,
  memoryRoute,
  needsYouRoute,
  browserRoute,
  rulesRoute,
  systemsRoute,
]);

export const router = createRouter({
  routeTree,
  // Served under /console — the router owns everything beneath it.
  basepath: "/console",
  defaultPreload: "intent",
});

declare module "@tanstack/react-router" {
  interface Register {
    router: typeof router;
  }
}
