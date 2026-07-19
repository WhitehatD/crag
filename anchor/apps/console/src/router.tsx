import {
  createRootRoute,
  createRoute,
  createRouter,
  lazyRouteComponent,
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
const loopRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/",
  component: lazyRouteComponent(() => import("./routes/Loop")),
});

const claimsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/claims",
  component: lazyRouteComponent(() => import("./routes/Claims")),
});

const reviewRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/review",
  component: lazyRouteComponent(() => import("./routes/Review")),
});

const groundingRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/grounding",
  component: lazyRouteComponent(() => import("./routes/Grounding")),
});

const corpusRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/corpus",
  component: lazyRouteComponent(() => import("./routes/Corpus")),
});

const sessionsRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/sessions",
  component: lazyRouteComponent(() => import("./routes/Sessions")),
});

// Infra — the ops overlay's page shell. The route lives in the public console
// (harmless, empty on the public engine); the private ops daemon's /infra/*
// endpoints populate it only where they exist. See aggregates.py CORE_MODULES
// + brain/apps/daemon/ops_infra.py.
const infraRoute = createRoute({
  getParentRoute: () => rootRoute,
  path: "/infra",
  component: lazyRouteComponent(() => import("./routes/Infra")),
});

// --- Console v3 surfaces (console-frontier-plan.md §4) ----------------------
// The five decision surfaces, each a dedicated compile-time page. They coexist
// with the v2 routes above; the manifest (aggregates.CORE_MODULES vs V3_MODULES,
// CRAG_CONSOLE_V3-gated) decides which set the nav renders. Memory lives at
// /memory (not /) so the v2 default landing (Loop at /) is untouched until flip.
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
  loopRoute,
  claimsRoute,
  reviewRoute,
  groundingRoute,
  corpusRoute,
  sessionsRoute,
  infraRoute,
  // v3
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
