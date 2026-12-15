// Chart geometry: four rows (permanent upper, primary upper, primary lower, permanent
// lower), each split at the midline; five surfaces per tooth.

import type { Surface } from "./model";

export const CELL = 44; // width of one tooth cell
export const BOX = 30; // side of the five-surface box
export const GAP = 16; // gap at the midline
export const ROW_H = 92; // number, symbols above, box, symbols below
export const LABEL_H = 14;

export const ROWS: readonly (readonly number[])[] = [
  [18, 17, 16, 15, 14, 13, 12, 11, 21, 22, 23, 24, 25, 26, 27, 28],
  [55, 54, 53, 52, 51, 61, 62, 63, 64, 65],
  [85, 84, 83, 82, 81, 71, 72, 73, 74, 75],
  [48, 47, 46, 45, 44, 43, 42, 41, 31, 32, 33, 34, 35, 36, 37, 38],
];

export const WIDTH = 16 * CELL + GAP;
export const HEIGHT = ROWS.length * ROW_H + 8;

/** Upper jaw: quadrants 1, 2, 5, 6. */
export function isUpper(t: number): boolean {
  const q = Math.floor(t / 10);
  return q === 1 || q === 2 || q === 5 || q === 6;
}

/** On the patient's right (drawn on the left half): quadrants 1, 4, 5, 8. */
export function isRightSide(t: number): boolean {
  const q = Math.floor(t / 10);
  return q === 1 || q === 4 || q === 5 || q === 8;
}

export interface Cell {
  tooth: number;
  row: number;
  col: number;
  /** Left edge of the cell. */
  x: number;
  /** Top of the row. */
  y: number;
  /** Top-left corner of the box. */
  bx: number;
  by: number;
}

export function cells(): Cell[] {
  const out: Cell[] = [];
  ROWS.forEach((row, r) => {
    const half = row.length / 2;
    // Primary rows are centred under the permanent ones.
    const offset = ((16 - row.length) / 2) * CELL;
    row.forEach((tooth, c) => {
      const x = offset + c * CELL + (c >= half ? GAP : 0);
      const y = r * ROW_H + 4;
      out.push({
        tooth,
        row: r,
        col: c,
        x,
        y,
        bx: x + (CELL - BOX) / 2,
        by: y + LABEL_H + 18,
      });
    });
  });
  return out;
}

/** The side of the box (top, right, bottom, left) a surface is drawn on, or centre. */
export type Side = "top" | "right" | "bottom" | "left" | "centre";

export function sideOf(tooth: number, s: Surface): Side {
  switch (s) {
    case "O":
      return "centre";
    case "V":
      return isUpper(tooth) ? "top" : "bottom";
    case "L":
      return isUpper(tooth) ? "bottom" : "top";
    case "M":
      // Mesial faces the midline.
      return isRightSide(tooth) ? "right" : "left";
    case "D":
      return isRightSide(tooth) ? "left" : "right";
  }
}

/** Polygon points of one side of a box at (x, y). */
export function sidePoints(x: number, y: number, side: Side): string {
  const s = BOX;
  const i = s / 4; // inset of the centre square
  const p = (a: number, b: number): string => `${x + a},${y + b}`;
  switch (side) {
    case "top":
      return [p(0, 0), p(s, 0), p(s - i, i), p(i, i)].join(" ");
    case "right":
      return [p(s, 0), p(s, s), p(s - i, s - i), p(s - i, i)].join(" ");
    case "bottom":
      return [p(0, s), p(i, s - i), p(s - i, s - i), p(s, s)].join(" ");
    case "left":
      return [p(0, 0), p(i, i), p(i, s - i), p(0, s)].join(" ");
    case "centre":
      return [p(i, i), p(s - i, i), p(s - i, s - i), p(i, s - i)].join(" ");
  }
}
