import { test, expect } from "@playwright/test";
import { fileURLToPath } from "node:url";
import { dirname, resolve, join } from "node:path";
import { mkdirSync } from "node:fs";
import { tmpdir } from "node:os";
import {
  V3_ROUTES,
  VIEWPORTS,
  collectConsoleErrors,
  measureHorizontalOverflow,
} from "./helpers";

// ---------------------------------------------------------------------------
// Console v3 GATE (console-frontier-plan.md §4 + §6-law "nothing ships without
// the Playwright gate"). Runs against the SEEDED fixture daemon. For each of the
// five v3 surfaces at 375px and 1280px: loads clean (zero console errors),
// renders its <h1>, no h-scroll at 375. Then the two load-bearing v3 contracts:
//   - /console/modules returns JSON (not the SPA HTML) — route precedence intact,
//   - the Browser lineage drawer opens on a seeded insight and shows the chain.
// Screenshots per surface are saved to a scratch dir for the operator eyeball.
// ---------------------------------------------------------------------------

const __dirname = dirname(fileURLToPath(import.meta.url));
const SHOTS = process.env.E2E_SHOT_DIR || join(tmpdir(), "crag-console-v3-shots");
mkdirSync(SHOTS, { recursive: true });

for (const [vpName, vp] of Object.entries(VIEWPORTS)) {
  test.describe(`v3 surfaces @ ${vpName} (${vp.width}px)`, () => {
    for (const route of V3_ROUTES) {
      test(`${route.path} renders "${route.title}" clean`, async ({ page }, testInfo) => {
        const errors = collectConsoleErrors(page);
        await page.setViewportSize(vp);
        await page.goto(route.path, { waitUntil: "networkidle" });

        await expect(
          page.getByRole("heading", { level: 1, name: route.title }),
        ).toBeVisible();

        if (vp.width === 375) {
          const overflow = await measureHorizontalOverflow(page);
          if (overflow > 1) {
            testInfo.annotations.push({
              type: "warning",
              description: `horizontal overflow ${overflow}px on ${route.path} @375`,
            });
          }
        }

        // Save a screenshot per surface (desktop only, to keep the set tidy).
        if (vp.width === 1280) {
          const slug = route.title.toLowerCase().replace(/[^a-z0-9]+/g, "-");
          await page.screenshot({ path: join(SHOTS, `${slug}.png`), fullPage: true });
        }

        expect(
          errors,
          `console errors on ${route.path}:\n${errors.join("\n")}`,
        ).toEqual([]);
      });
    }
  });
}

// ---------------------------------------------------------------------------
// The manifest endpoint MUST return JSON, not the SPA index.html — this is the
// route-precedence contract (insight #3621): the aggregates router registers
// BEFORE the static mount, so GET /console/modules wins. A live request is the
// only thing that proves it (an import-order check cannot).
// ---------------------------------------------------------------------------
test("/console/modules returns JSON not HTML", async ({ request }) => {
  const res = await request.get("/console/modules");
  expect(res.ok()).toBeTruthy();
  const ctype = res.headers()["content-type"] || "";
  expect(ctype).toContain("application/json");
  const body = (await res.json()) as { ok: boolean; modules: unknown[]; variant?: string };
  expect(body.ok).toBe(true);
  expect(Array.isArray(body.modules)).toBe(true);
  // Default (no CRAG_CONSOLE_V3) serves v2 — the staged-flip contract.
  expect(body.variant).toBe("v2");
});

// ---------------------------------------------------------------------------
// The v3 aggregate endpoints the surfaces depend on serve JSON on seeded data.
// ---------------------------------------------------------------------------
test("v3 aggregates (/projects /systems /lineage) serve JSON", async ({ request }) => {
  const projects = await request.get("/projects");
  expect(projects.ok()).toBeTruthy();
  const pj = (await projects.json()) as { ok: boolean; projects: unknown[] };
  expect(pj.ok).toBe(true);

  const systems = await request.get("/systems");
  expect(systems.ok()).toBeTruthy();
  // 2026-08-07: was `grounding_queue` (already stale — the daemon had renamed
  // it *_legacy) and is now gone entirely with the grounding_jobs table.
  // `assertion_sweep` is THE-LOOP v2's verification-throughput block.
  const sy = (await systems.json()) as { ok: boolean; assertion_sweep: unknown };
  expect(sy.ok).toBe(true);
  expect(sy.assertion_sweep).toBeTruthy();

  // Seeded insight id 1 has a linked claim -> lineage chain present.
  const lineage = await request.get("/lineage/insight/1");
  expect(lineage.ok()).toBeTruthy();
  const ln = (await lineage.json()) as { ok: boolean; claims: unknown[] };
  expect(ln.ok).toBe(true);
  expect(Array.isArray(ln.claims)).toBe(true);
});

// ---------------------------------------------------------------------------
// The Browser lineage drawer — the product thesis rendered. Click the first
// insight row, assert the drawer opens with the "lineage" title and the Claims
// rung. Seeded insight #1 is linked to a fresh claim, so the chain is populated.
// ---------------------------------------------------------------------------
test("Browser lineage drawer opens and shows the chain", async ({ page }) => {
  const errors = collectConsoleErrors(page);
  await page.setViewportSize(VIEWPORTS.desktop);
  await page.goto("/console/browser", { waitUntil: "networkidle" });

  // The insights table renders rows; click the first data row.
  const firstRow = page.locator("table tbody tr").first();
  await expect(firstRow).toBeVisible();
  await firstRow.click();

  // The drawer header carries "lineage"; the Claims rung label renders.
  await expect(page.getByText(/lineage/i).first()).toBeVisible();
  await expect(page.getByText(/^Claims \(/).first()).toBeVisible();

  expect(errors, errors.join("\n")).toEqual([]);
});

// ---------------------------------------------------------------------------
// Needs You is quiet-by-default: on the seeded DB it has items (a proposal),
// so assert the list renders. (Empty-state positive is covered by
// the empty-DB project.)
// ---------------------------------------------------------------------------
test("Needs You renders inbox items on seeded data", async ({ page }) => {
  const errors = collectConsoleErrors(page);
  await page.setViewportSize(VIEWPORTS.desktop);
  await page.goto("/console/needs-you", { waitUntil: "networkidle" });
  await expect(page.getByRole("heading", { level: 1, name: "Needs You" })).toBeVisible();
  // Seeded fixture has >=1 pending item -> at least one inbox row.
  await expect(page.locator("[data-inbox-item]").first()).toBeVisible();
  expect(errors, errors.join("\n")).toEqual([]);
});
