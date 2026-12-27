export type DiffSide = "old" | "new";

export interface PatchRow {
  prefix: " " | "+" | "-" | "\\";
  text: string;
  old?: number;
  new?: number;
}

export interface PatchHunk {
  header: string;
  rows: PatchRow[];
}

const HUNK = /^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/;
const MAX_LINE = 0xffff_ffff;

function scanPatch(patch: string, hunks?: PatchHunk[]) {
  const lines = patch.split("\n");
  if (lines.at(-1) === "") lines.pop();
  let changed = 0;
  let lastOld = 0;
  let lastNew = 0;
  for (let i = 0; i < lines.length; i++) {
    const header = lines[i]!.replace(/\r$/, "");
    const match = HUNK.exec(header);
    if (!match) continue;
    let old = Number(match[1]);
    let oldLeft = Number(match[2] ?? 1);
    let newer = Number(match[3]);
    let newLeft = Number(match[4] ?? 1);
    if (Math.max(old, newer, oldLeft, newLeft, old + oldLeft - 1, newer + newLeft - 1) > MAX_LINE) break;
    if ((oldLeft && old <= lastOld) || (newLeft && newer <= lastNew)) break;

    const rows: PatchRow[] | undefined = hunks ? [] : undefined;
    let hunkChanges = 0;
    // Consume the declared coordinates. Header-looking source lines are still rows here.
    while ((oldLeft || newLeft) && ++i < lines.length) {
      const line = lines[i]!.replace(/\r$/, "");
      const body = line.slice(1);
      if (line.startsWith("\\ ")) {
        rows?.push({ prefix: "\\", text: body });
      } else if ((line === "" || line[0] === " ") && oldLeft && newLeft) {
        rows?.push({ prefix: " ", text: body, old, new: newer });
        old++;
        newer++;
        oldLeft--;
        newLeft--;
      } else if (line[0] === "-" && oldLeft) {
        rows?.push({ prefix: "-", text: body, old });
        old++;
        oldLeft--;
        hunkChanges++;
      } else if (line[0] === "+" && newLeft) {
        rows?.push({ prefix: "+", text: body, new: newer });
        newer++;
        newLeft--;
        hunkChanges++;
      } else break;
    }
    // Do not present unanchorable rows when a hunk is incomplete.
    if (oldLeft || newLeft) break;
    while (lines[i + 1]?.startsWith("\\ ")) {
      rows?.push({ prefix: "\\", text: lines[i + 1]!.slice(1).replace(/\r$/, "") });
      i++;
    }
    lastOld = Math.max(lastOld, old - 1);
    lastNew = Math.max(lastNew, newer - 1);
    changed += hunkChanges;
    if (rows) hunks?.push({ header, rows });
  }
  return changed;
}

export function parseUnifiedPatch(patch: string): PatchHunk[] {
  const hunks: PatchHunk[] = [];
  scanPatch(patch, hunks);
  return hunks;
}

/** File summaries count changed rows without retaining parsed hunks. */
export const countChangedLines = (patch: string) => scanPatch(patch);
