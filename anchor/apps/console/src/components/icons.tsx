// Hand-drawn minimal SVG icon set. No icon font, no library — each is a 16x16
// stroked glyph inheriting currentColor. Kept tiny and consistent (1.5 stroke,
// round caps) to match the flat crag aesthetic.

type P = { size?: number; className?: string };

function svg(size: number, className: string | undefined, children: React.ReactNode) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.5"
      strokeLinecap="round"
      strokeLinejoin="round"
      className={className}
      aria-hidden
    >
      {children}
    </svg>
  );
}

// Loop — a cycle arrow.
export const IconLoop = ({ size = 16, className }: P) =>
  svg(size, className, (
    <>
      <path d="M13 8a5 5 0 1 1-1.5-3.5" />
      <path d="M13 2v3h-3" />
    </>
  ));

// Claims — a document with a check.
export const IconClaims = ({ size = 16, className }: P) =>
  svg(size, className, (
    <>
      <path d="M4 2h5l3 3v9H4z" />
      <path d="M6.5 9.5 8 11l2.5-3" />
    </>
  ));

// Review — an inbox tray.
export const IconReview = ({ size = 16, className }: P) =>
  svg(size, className, (
    <>
      <path d="M2 9v4h12V9l-2-6H4z" />
      <path d="M2 9h3l1 2h4l1-2h3" />
    </>
  ));

// Grounding — a target.
export const IconGrounding = ({ size = 16, className }: P) =>
  svg(size, className, (
    <>
      <circle cx="8" cy="8" r="6" />
      <circle cx="8" cy="8" r="2.5" />
    </>
  ));

// Corpus — stacked layers.
export const IconCorpus = ({ size = 16, className }: P) =>
  svg(size, className, (
    <>
      <path d="M8 2 2 5l6 3 6-3z" />
      <path d="M2 8l6 3 6-3" />
      <path d="M2 11l6 3 6-3" />
    </>
  ));

// Sessions — a clock.
export const IconSessions = ({ size = 16, className }: P) =>
  svg(size, className, (
    <>
      <circle cx="8" cy="8" r="6" />
      <path d="M8 5v3l2 1.5" />
    </>
  ));

// Help / glossary — a question mark in a circle.
export const IconHelp = ({ size = 16, className }: P) =>
  svg(size, className, (
    <>
      <circle cx="8" cy="8" r="6.5" />
      <path d="M6.2 6.2a1.8 1.8 0 1 1 2.6 1.7c-.6.4-.8.7-.8 1.3" />
      <path d="M8 11.6h.01" />
    </>
  ));

// Refresh — circular arrows.
export const IconRefresh = ({ size = 16, className }: P) =>
  svg(size, className, (
    <>
      <path d="M13 8a5 5 0 0 1-8.5 3.5" />
      <path d="M3 8a5 5 0 0 1 8.5-3.5" />
      <path d="M11.5 2v2.5H9" />
      <path d="M4.5 14v-2.5H7" />
    </>
  ));

// Close — an X.
export const IconClose = ({ size = 16, className }: P) =>
  svg(size, className, (
    <>
      <path d="M4 4l8 8M12 4l-8 8" />
    </>
  ));

// Chevron down — for expandable panels.
export const IconChevron = ({ size = 16, className }: P) =>
  svg(size, className, <path d="M4 6l4 4 4-4" />);

// Infra — a small server/stack glyph (ops overlay module).
export const IconInfra = ({ size = 16, className }: P) =>
  svg(size, className, (
    <>
      <rect x="2.5" y="2.5" width="11" height="4" rx="1" />
      <rect x="2.5" y="9.5" width="11" height="4" rx="1" />
      <path d="M5 4.5h.01" />
      <path d="M5 11.5h.01" />
    </>
  ));

// --- v3 surface icons -------------------------------------------------------

// Memory — a cockpit gauge (the trust hero surface).
export const IconMemory = ({ size = 16, className }: P) =>
  svg(size, className, (
    <>
      <path d="M2.5 11a5.5 5.5 0 0 1 11 0" />
      <path d="M8 11l3-2.5" />
      <path d="M2.5 11h1M12.5 11h1M8 5.5v1" />
    </>
  ));

// Needs You — an inbox tray with an attention dot.
export const IconInbox = ({ size = 16, className }: P) =>
  svg(size, className, (
    <>
      <path d="M2 9v4h12V9l-2-6H6" />
      <path d="M2 9h3l1 2h4l1-2h3" />
      <circle cx="12" cy="3.5" r="1.6" />
    </>
  ));

// Browser — a magnifier over layers (the corpus + lineage surface).
export const IconBrowser = ({ size = 16, className }: P) =>
  svg(size, className, (
    <>
      <circle cx="7" cy="7" r="4" />
      <path d="M10 10l3.5 3.5" />
    </>
  ));

// Rules — a gavel / balance (memory become law).
export const IconRules = ({ size = 16, className }: P) =>
  svg(size, className, (
    <>
      <path d="M8 2v12" />
      <path d="M3 5h10" />
      <path d="M3 5l-1.5 3.5h3zM13 5l-1.5 3.5h3z" />
      <path d="M5 14h6" />
    </>
  ));

// Systems — nested gears / machinery.
export const IconSystems = ({ size = 16, className }: P) =>
  svg(size, className, (
    <>
      <circle cx="8" cy="8" r="2.2" />
      <path d="M8 1.5v2M8 12.5v2M1.5 8h2M12.5 8h2M3.5 3.5l1.4 1.4M11.1 11.1l1.4 1.4M12.5 3.5l-1.4 1.4M4.9 11.1l-1.4 1.4" />
    </>
  ));

// External link — for the "powered by crag" badge.
export const IconExternal = ({ size = 16, className }: P) =>
  svg(size, className, (
    <>
      <path d="M6 3H3v10h10v-3" />
      <path d="M9 3h4v4" />
      <path d="M13 3l-6 6" />
    </>
  ));
