import { LIMITS, type AnchorRange } from "./api";
import { extend, type Selection } from "./selection";
import type { DiffSide, PatchHunk } from "./unified-patch";

export interface DiffSelection extends Selection, AnchorRange {
  hunk: number;
  quote: string;
}

export type DiffSelectionProblem = "diffSelectionBoundary" | "tooManyLines" | "tooLong";

export interface DiffPoint {
  hunk: number;
  side: DiffSide;
  line: number;
}

interface IndexedPoint extends DiffPoint {
  row: number;
  index: number;
  text: string;
}

export function indexPatch(hunks: PatchHunk[]) {
  const points: Record<DiffSide, IndexedPoint[]> = { old: [], new: [] };
  const byLine = { old: new Map<number, IndexedPoint>(), new: new Map<number, IndexedPoint>() };
  let rowIndex = 0;
  hunks.forEach((hunk, hunkIndex) => hunk.rows.forEach(row => {
    for (const side of ["old", "new"] as const) {
      const line = row[side];
      if (line === undefined) continue;
      const point = { hunk: hunkIndex, side, line, row: rowIndex, index: points[side].length, text: row.text };
      points[side].push(point);
      byLine[side].set(line, point);
    }
    rowIndex++;
  }));
  return { points, byLine };
}

type PatchIndex = ReturnType<typeof indexPatch>;

export function diffSelection(path: string, patch: PatchIndex, from: DiffPoint, to: DiffPoint): DiffSelection | DiffSelectionProblem {
  if (from.side !== to.side || from.hunk !== to.hunk) return "diffSelectionBoundary";
  const { side, hunk } = from;
  const range = extend({ start: from.line, end: from.line }, { start: to.line, end: to.line });
  if (range.end - range.start + 1 > LIMITS.lines) return "tooManyLines";
  const first = patch.byLine[side].get(range.start);
  const last = patch.byLine[side].get(range.end);
  if (!first || !last || first.hunk !== hunk || last.hunk !== hunk) return "diffSelectionBoundary";
  // The server strips trailing spaces, tabs and CRs when it freezes a quotation.
  const quote = patch.points[side].slice(first.index, last.index + 1).map(point => point.text.replace(/[ \t\r]+$/, "")).join("\n");
  if (new TextEncoder().encode(quote).length > LIMITS.quoteBytes) return "tooLong";
  return { ...range, path, side, hunk, quote };
}

export function nearestSide(points: readonly IndexedPoint[], row: number) {
  let left = 0;
  let right = points.length;
  while (left < right) {
    const middle = Math.floor((left + right) / 2);
    if (points[middle]!.row < row) left = middle + 1;
    else right = middle;
  }
  const next = points[left];
  const previous = points[left - 1];
  return previous && (!next || row - previous.row < next.row - row) ? previous : next;
}
