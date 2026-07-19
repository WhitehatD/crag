import { test, expect } from "@playwright/test";
import { VIEWPORTS, collectConsoleErrors } from "./helpers";

// ---------------------------------------------------------------------------
// The STAGED MANIFEST FLIP, proven end-to-end. This project's daemon boots with
// CRAG_CONSOLE_V3=1, so /console/modules serves the five v3 decision surfaces.
// The nav is DATA (design law 6): the rendered nav must equal the v3 manifest,
// and the default landing "/" must follow the data to the first module (Memory,
// at /memory — the manifest owns no "/" route in v3).
// This is exactly what flipping the default will do — verified here BEFORE the
// flip ever changes what a stock daemon serves.
// ---------------------------------------------------------------------------

test("flipped manifest serves the five v3 modules", async ({ request }) => {
  const res = await request.get("/console/modules");
  expect(res.ok()).toBeTruthy();
  const body = (await res.json()) as {
    ok: boolean;
    variant?: string;
    modules: { id: string; title: string; route: string }[];
  };
  expect(body.ok).toBe(true);
  expect(body.variant).toBe("v3");
  expect(body.modules.map((m) => m.id)).toEqual([
    "memory",
    "needs-you",
    "browser",
    "rules",
    "systems",
  ]);
});

test("nav renders the v3 manifest and / lands on Memory", async ({ page, request }) => {
  const errors = collectConsoleErrors(page);
  await page.setViewportSize(VIEWPORTS.desktop);

  const res = await request.get("/console/modules");
  const body = (await res.json()) as { modules: { title: string }[] };
  const manifestTitles = body.modules.map((m) => m.title);

  await page.goto("/console/", { waitUntil: "networkidle" });

  // Data-driven landing: the v3 manifest owns no "/", so the shell redirects to
  // the first module (Memory) and the cockpit renders.
  await expect(page.getByRole("heading", { level: 1, name: "Memory" })).toBeVisible();
  await expect(page).toHaveURL(/\/console\/memory/);

  // The desktop nav renders one link per manifest module.
  const navLinks = page.locator("header nav a");
  await expect(navLinks).toHaveCount(manifestTitles.length);
  const rendered = (await navLinks.allInnerTexts()).map((t) => t.trim());
  for (const title of manifestTitles) {
    expect(rendered.some((r) => r.includes(title))).toBeTruthy();
  }

  expect(errors, errors.join("\n")).toEqual([]);
});

test("v3 nav navigates across all five surfaces", async ({ page }) => {
  const errors = collectConsoleErrors(page);
  await page.setViewportSize(VIEWPORTS.desktop);
  await page.goto("/console/memory", { waitUntil: "networkidle" });

  const surfaces = [
    { label: "Needs You", h1: "Needs You" },
    { label: "Browser", h1: "Browser" },
    { label: "Rules", h1: "Rules" },
    { label: "Systems", h1: "Systems" },
    { label: "Memory", h1: "Memory" },
  ];
  for (const s of surfaces) {
    await page.locator("header nav a", { hasText: s.label }).first().click();
    await expect(page.getByRole("heading", { level: 1, name: s.h1 })).toBeVisible();
  }

  expect(errors, errors.join("\n")).toEqual([]);
});
