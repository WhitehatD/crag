// Loaded with node --import: Date in this process reads the replayed time, so a memory system
// replayed from a transcript stamps what it records with the time it really happened.
// AB_NOW (an ISO instant) fixes it for a short-lived process; AB_NOW_FILE (a file holding one)
// lets a long-lived server follow the replay as it advances.
import { readFileSync } from "node:fs";
const Real = Date;
const fixed = Date.parse(process.env.AB_NOW || "");
const file = process.env.AB_NOW_FILE;
let cache = [0, NaN];
function replayed() {
  if (!Number.isNaN(fixed)) return fixed;
  if (!file) return NaN;
  const t = Real.now();
  if (t - cache[0] > 20) {
    try { cache = [t, Date.parse(readFileSync(file, "utf-8").trim())]; } catch { cache = [t, NaN]; }
  }
  return cache[1];
}
globalThis.Date = class extends Real {
  constructor(...a) {
    if (a.length) { super(...a); return; }
    const r = replayed();
    super(Number.isNaN(r) ? Real.now() : r);
  }
  static now() { const r = replayed(); return Number.isNaN(r) ? Real.now() : r; }
};
