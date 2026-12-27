import { expect, it } from "vitest";
import { diffSelection, indexPatch } from "./diff-selection";
import { countChangedLines, parseUnifiedPatch } from "./unified-patch";

const patch = [
  "diff --git a/file b/file", "--- a/file", "+++ b/file",
  "@@ -1,3 +1,4 @@ header", " unchanged", "---- title", "++++ new title",
  "+<script>hello</script>", "", "@@ -10 +11 @@", "-before", "\\ No newline at end of file",
  "+\u732b\ud83d\ude00", "\\ No newline at end of file", "",
].join("\r\n");

it("counts several hunks, blank context, header-like rows, Unicode and newline notes in CRLF", () => {
  const hunks = parseUnifiedPatch(patch);
  expect(hunks).toHaveLength(2);
  expect(hunks[0]).toEqual({ header: "@@ -1,3 +1,4 @@ header", rows: [
    { prefix: " ", text: "unchanged", old: 1, new: 1 },
    { prefix: "-", text: "--- title", old: 2 },
    { prefix: "+", text: "+++ new title", new: 2 },
    { prefix: "+", text: "<script>hello</script>", new: 3 },
    { prefix: " ", text: "", old: 3, new: 4 },
  ] });
  expect(hunks[1]!.rows).toEqual([
    { prefix: "-", text: "before", old: 10 }, { prefix: "\\", text: " No newline at end of file" },
    { prefix: "+", text: "\u732b\ud83d\ude00", new: 11 }, { prefix: "\\", text: " No newline at end of file" },
  ]);
  expect(countChangedLines(patch)).toBe(5);
});

it("supports empty and metadata-only files and one-sided hunks", () => {
  expect(parseUnifiedPatch("")).toEqual([]);
  expect(countChangedLines("diff --git a/a b/a\nold mode 100644\nnew mode 100755\n")).toBe(0);
  expect(parseUnifiedPatch("@@ -0,0 +1 @@\n+\n")[0]!.rows).toEqual([{ prefix: "+", text: "", new: 1 }]);
  expect(parseUnifiedPatch("@@ -1 +0,0 @@\n-\n")[0]!.rows).toEqual([{ prefix: "-", text: "", old: 1 }]);
});

it("discards incomplete hunks and unanchorable overlapping line numbers", () => {
  const valid = "@@ -1 +1 @@\n-a\n+b\n";
  expect(parseUnifiedPatch(`${valid}@@ -2,2 +2,2 @@\n y\n`)).toEqual(parseUnifiedPatch(valid));
  expect(parseUnifiedPatch(valid.repeat(2))).toEqual(parseUnifiedPatch(valid));
});

it("quotes either side and enforces the hunk and side boundary", () => {
  const index = indexPatch(parseUnifiedPatch(patch));
  const old = (line: number) => index.byLine.old.get(line)!;
  const newer = (line: number) => index.byLine.new.get(line)!;
  expect(diffSelection("a", index, old(3), old(1))).toMatchObject({
    path: "a", side: "old", start: 1, end: 3, from: { start: 3, end: 3 }, quote: "unchanged\n--- title\n",
  });
  expect(diffSelection("a", index, newer(4), newer(4))).toMatchObject({ quote: "" });
  expect(diffSelection("a", index, old(2), newer(2))).toBe("diffSelectionBoundary");
  expect(diffSelection("a", index, old(2), old(10))).toBe("diffSelectionBoundary");
});

it("enforces line and UTF-8 byte limits on the same quote the server builds", () => {
  const rows = `@@ -0,0 +1,201 @@\n${"+x\t \n".repeat(201)}`;
  const index = indexPatch(parseUnifiedPatch(rows));
  const line = (n: number) => index.byLine.new.get(n)!;
  expect(diffSelection("a", index, line(1), line(200))).toMatchObject({ end: 200, quote: Array(200).fill("x").join("\n") });
  expect(diffSelection("a", index, line(1), line(201))).toBe("tooManyLines");
  for (const [characters, problem] of [[4096, false], [4097, true]] as const) {
    const text = "\u00e9".repeat(characters);
    const unicode = indexPatch(parseUnifiedPatch(`@@ -0,0 +1 @@\n+${text} \r\n`));
    const last = unicode.byLine.new.get(1)!;
    const result = diffSelection("a", unicode, last, last);
    if (problem) expect(result).toBe("tooLong");
    else expect(result).toMatchObject({ quote: text });
  }
});
