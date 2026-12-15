// SVG drawing of one tooth: the five surfaces and the book's symbols (DATA_MODEL §4).
// Colour on screen: metal/amalgam black, tooth-coloured green (hatched), sealant pink,
// gold red. Symbols that are letters (NON, IPX, PRD …) are the codes themselves.

import { BOX, CELL, type Cell, LABEL_H, sideOf, sidePoints } from "./layout";
import { type Code, SURFACES, type Surface, type ToothState } from "./model";

export const NS = "http://www.w3.org/2000/svg";

const COLOURS: Record<string, string> = {
  black: "#111",
  green: "#1d8a3a",
  pink: "#d1467f",
  red: "#c62828",
};

export function colour(c: string | null): string {
  return (c && COLOURS[c]) || "#333";
}

export function el<K extends keyof SVGElementTagNameMap>(
  name: K,
  attrs: Record<string, string | number>,
  parent?: Element,
): SVGElementTagNameMap[K] {
  const e = document.createElementNS(NS, name);
  for (const [k, v] of Object.entries(attrs)) e.setAttribute(k, String(v));
  parent?.appendChild(e);
  return e;
}

/** Hatch patterns, one per colour, with ids under `prefix`. */
export function defs(svg: SVGSVGElement, prefix: string): void {
  const d = el("defs", {}, svg);
  for (const [name, c] of Object.entries(COLOURS).concat([["none", "#333"]])) {
    const p = el(
      "pattern",
      {
        id: `${prefix}-hatch-${name}`,
        width: 4,
        height: 4,
        patternUnits: "userSpaceOnUse",
        patternTransform: "rotate(45)",
      },
      d,
    );
    el("rect", { width: 4, height: 4, fill: "#fff" }, p);
    el("line", { x1: 0, y1: 0, x2: 0, y2: 4, stroke: c, "stroke-width": 2 }, p);
  }
}

function hatch(prefix: string, c: string | null): string {
  return `url(#${prefix}-hatch-${c && COLOURS[c] ? c : "none"})`;
}

/** Draws a tooth into `g` from its state. */
export function drawTooth(
  g: SVGGElement,
  cell: Cell,
  state: ToothState | null,
  codes: Map<string, Code>,
  prefix: string,
  opts: { picked: string | null; fromVisit: boolean },
): void {
  const { tooth, bx, by, x, y } = cell;
  const midX = x + CELL / 2;
  // A transparent hit area under everything, so the whole cell answers a tap.
  el("rect", { x, y, width: CELL, height: by + BOX + 26 - y, fill: "transparent", class: "hit" }, g);

  // Tooth number.
  const num = el(
    "text",
    { x: midX, y: y + LABEL_H - 3, "text-anchor": "middle", class: "num" },
    g,
  );
  num.textContent = String(tooth);
  if (opts.fromVisit) num.classList.add("this-visit");

  const fills = new Map<Surface, string>();
  const outlined = new Set<Surface>();
  let border: { colour: string; hatched: boolean } | null = null;
  const above: string[] = [];
  const below: { kind: "text" | "tri-solid" | "tri-open"; text?: string }[] = [];
  const over: string[] = [];
  let bridge: string | null = null;

  for (const e of state?.entries ?? []) {
    const c = codes.get(e.code);
    if (!c) continue;
    const surfaces = (e.surfaces ?? "").split("") as Surface[];
    switch (c.symbol) {
      case "surface-outline":
        surfaces.forEach((s) => outlined.add(s));
        break;
      case "surface-solid":
        surfaces.forEach((s) => fills.set(s, colour(c.colour ?? "black")));
        break;
      case "surface-hatched":
        surfaces.forEach((s) => fills.set(s, hatch(prefix, c.colour)));
        break;
      case "crown-border":
        border = { colour: colour(c.colour), hatched: false };
        break;
      case "crown-border-hatched":
        border = { colour: colour(c.colour), hatched: true };
        break;
      case "bridge":
      case "bridge-hatched":
        border = { colour: colour(c.colour), hatched: c.symbol === "bridge-hatched" };
        bridge = colour(c.colour);
        break;
      case "bridge-end":
        border = { colour: "#111", hatched: false };
        bridge = "#111";
        break;
      case "triangle-solid-below":
        below.push({ kind: "tri-solid" });
        break;
      case "triangle-open-below":
        below.push({ kind: "tri-open" });
        break;
      case "hash-over":
      case "root-check-over":
      case "cross-over":
      case "pontic-cross":
        over.push(c.symbol);
        break;
      case "cross-text-prd":
      case "cross-text-fld":
        over.push("cross-over");
        below.push({ kind: "text", text: c.code.toUpperCase() });
        break;
      default:
        if (c.symbol.startsWith("text-above-")) above.push(c.code.toUpperCase());
        else if (c.symbol.startsWith("text-below-")) below.push({ kind: "text", text: c.code.toUpperCase() });
    }
  }

  // Bridge bar behind the box, across the whole cell so neighbours join.
  if (bridge) {
    el("line", { x1: x, y1: by + BOX / 2, x2: x + CELL, y2: by + BOX / 2, stroke: bridge, "stroke-width": 4 }, g);
  }

  const picked = new Set<Surface>(
    opts.picked === null ? [] : (opts.picked.split("") as Surface[]),
  );
  const wholePicked = opts.picked === "";

  for (const s of SURFACES) {
    const side = sideOf(tooth, s);
    let fill = fills.get(s) ?? "#fff";
    if (border?.hatched && !fills.has(s)) fill = hatch(prefix, "green");
    const poly = el(
      "polygon",
      {
        points: sidePoints(bx, by, side),
        fill,
        stroke: outlined.has(s) ? "#111" : "#8a94a3",
        "stroke-width": outlined.has(s) ? 2.6 : 1,
        class: "surface",
        "data-surface": s,
      },
      g,
    );
    if (picked.has(s)) poly.classList.add("picked");
  }
  // Box outline; crowns get a thick border.
  el(
    "rect",
    {
      x: bx,
      y: by,
      width: BOX,
      height: BOX,
      fill: "none",
      stroke: border ? border.colour : "#8a94a3",
      "stroke-width": border ? 3.5 : 1,
      class: wholePicked ? "box picked" : "box",
    },
    g,
  );

  for (const o of over) {
    const p = 3;
    if (o === "cross-over" || o === "pontic-cross") {
      el("path", { d: `M${bx - p},${by - p} L${bx + BOX + p},${by + BOX + p} M${bx + BOX + p},${by - p} L${bx - p},${by + BOX + p}`, stroke: "#111", "stroke-width": 2, fill: "none" }, g);
    } else if (o === "hash-over") {
      const a = BOX / 3;
      el("path", { d: `M${bx + a},${by - p} L${bx + a},${by + BOX + p} M${bx + 2 * a},${by - p} L${bx + 2 * a},${by + BOX + p} M${bx - p},${by + a} L${bx + BOX + p},${by + a} M${bx - p},${by + 2 * a} L${bx + BOX + p},${by + 2 * a}`, stroke: "#111", "stroke-width": 1.8, fill: "none" }, g);
    } else if (o === "root-check-over") {
      el("path", { d: `M${bx - 2},${by + BOX * 0.55} L${bx + BOX * 0.35},${by + BOX + 2} L${bx + BOX + 3},${by - 4}`, stroke: "#111", "stroke-width": 2.2, fill: "none" }, g);
    }
  }

  // Letters above the box (NON, UNE, PRE, ANO) and the arrow.
  if (above.length) {
    const t = el("text", { x: midX, y: by - 5, "text-anchor": "middle", class: "sym" }, g);
    t.textContent = above.join(" ");
  }
  if (state?.arrow) drawArrow(g, midX, by - (above.length ? 16 : 7), state.arrow);

  // Below the box: triangles (rct solid, nvt open) and letters (IPX, PRD, FLD).
  let yb = by + BOX + 3;
  for (const b of below) {
    if (b.kind === "text") {
      const t = el("text", { x: midX, y: yb + 9, "text-anchor": "middle", class: "sym" }, g);
      t.textContent = b.text ?? "";
      yb += 11;
    } else {
      el("polygon", { points: `${midX - 6},${yb} ${midX + 6},${yb} ${midX},${yb + 10}`, fill: b.kind === "tri-solid" ? "#111" : "#fff", stroke: "#111", "stroke-width": 1.4 }, g);
      yb += 12;
    }
  }

  // Caries / calculus flags: small marks at the box's top corners.
  if (state?.has_caries) el("circle", { cx: bx - 4, cy: by - 4, r: 2.6, fill: "#c62828", class: "flag" }, g);
  if (state?.has_calculus) el("rect", { x: bx + BOX + 1.5, y: by - 6.5, width: 5, height: 5, fill: "#8a6d1d", class: "flag" }, g);
}

function drawArrow(g: SVGGElement, cx: number, cy: number, a: string): void {
  const attrs = { stroke: "#0f6e7a", "stroke-width": 2, fill: "none" };
  switch (a) {
    case "left":
      el("path", { ...attrs, d: `M${cx + 9},${cy} L${cx - 9},${cy} M${cx - 5},${cy - 4} L${cx - 9},${cy} L${cx - 5},${cy + 4}` }, g);
      break;
    case "right":
      el("path", { ...attrs, d: `M${cx - 9},${cy} L${cx + 9},${cy} M${cx + 5},${cy - 4} L${cx + 9},${cy} L${cx + 5},${cy + 4}` }, g);
      break;
    case "rotate_left":
      el("path", { ...attrs, d: `M${cx + 8},${cy + 3} A8,6 0 0 0 ${cx - 8},${cy + 3} M${cx - 11},${cy - 1} L${cx - 8},${cy + 3} L${cx - 4},${cy}` }, g);
      break;
    case "rotate_right":
      el("path", { ...attrs, d: `M${cx - 8},${cy + 3} A8,6 0 0 1 ${cx + 8},${cy + 3} M${cx + 11},${cy - 1} L${cx + 8},${cy + 3} L${cx + 4},${cy}` }, g);
      break;
  }
}
