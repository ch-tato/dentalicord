// Data passed in by the page (JSON), the tooth state and the book's notation.
// No visible text lives here: every label comes from `labels`.

export type Arrow = "left" | "right" | "rotate_left" | "rotate_right";
export type Surface = "M" | "O" | "D" | "V" | "L";
export const SURFACES: readonly Surface[] = ["M", "O", "D", "V", "L"];

export interface Entry {
  surfaces: string | null;
  code: string;
  note: string | null;
}

export interface ToothState {
  has_caries: boolean | null;
  has_calculus: boolean | null;
  arrow: Arrow | null;
  entries: Entry[];
}

export interface ChartTooth {
  tooth: number;
  source: "visit" | "earlier";
  visit_no: number | null;
  date: string | null;
  notation: string;
  state: ToothState;
}

export interface Code {
  code: string;
  group: string;
  label: string;
  takes_surfaces: boolean;
  symbol: string;
  colour: string | null;
}

export interface Data {
  mode: "chart" | "pick";
  surfaces: boolean;
  editable: boolean;
  base: string;
  codes: Code[];
  chart: ChartTooth[];
  labels: Record<string, string>;
  /** Teeth named in the complaint (3.1), marked on the chart. */
  complaint?: number[];
}

export function emptyState(): ToothState {
  return { has_caries: null, has_calculus: null, arrow: null, entries: [] };
}

/** Surfaces in the book's order (M O D V L), each once. */
export function normalizeSurfaces(s: string): string {
  const up = s.toUpperCase();
  return SURFACES.filter((x) => up.includes(x)).join("");
}

/** Book notation (p. 13–14): `O cof-rct`, `mis-pon-pob`, `cfr "½ insisal"`. */
export function notation(entries: Entry[]): string {
  return entries
    .map((e) => {
      let s = e.surfaces ? `${e.surfaces} ${e.code}` : e.code;
      if (e.note) s += ` "${e.note}"`;
      return s;
    })
    .join("-");
}

/** Every FDI tooth: permanent 11–48, primary 51–85. */
export function isFdi(t: number): boolean {
  const q = Math.floor(t / 10);
  const n = t % 10;
  return (q >= 1 && q <= 4 && n >= 1 && n <= 8) || (q >= 5 && q <= 8 && n >= 1 && n <= 5);
}

/** A pick on the picker input: `16:MO 26`. */
export interface Pick {
  tooth: number;
  surfaces: string;
}

export function parsePicks(value: string): Pick[] {
  const out: Pick[] = [];
  for (const part of value.split(/[\s,]+/)) {
    if (!part) continue;
    const [t, s = ""] = part.split(":");
    const tooth = Number(t);
    if (!Number.isInteger(tooth) || !isFdi(tooth)) continue;
    if (out.some((p) => p.tooth === tooth)) continue;
    out.push({ tooth, surfaces: normalizeSurfaces(s) });
  }
  return out.sort((a, b) => a.tooth - b.tooth);
}

export function picksValue(picks: Pick[]): string {
  return picks
    .slice()
    .sort((a, b) => a.tooth - b.tooth)
    .map((p) => (p.surfaces ? `${p.tooth}:${p.surfaces}` : String(p.tooth)))
    .join(" ");
}
