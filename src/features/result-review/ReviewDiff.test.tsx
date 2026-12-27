import { act, useState } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { DiffFileList } from "./DiffFileList";
import { ReviewDiff, type DiffSelection } from "./ReviewDiff";
import { rt, type DiffFile } from "./api";

const textFile: DiffFile = {
  path: "src/main.ts", status: "modified", binary: false,
  patch: "@@ -2,3 +2,3 @@\n initial\n-before\n+<img src=x>\n end\n@@ -25 +25 @@\n-old\n+new\n",
};
const otherFile: DiffFile = { path: "images/icon.png", status: "added", binary: true, omitted: "binary" };
const action = vi.fn();
const announce = vi.fn();
const marked = vi.fn();
const jumped = vi.fn();
let host: HTMLDivElement;
let root: Root;

beforeEach(() => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
  vi.clearAllMocks();
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); });

function Viewer({ tapRange = false, file = textFile, jump = null }: {
  tapRange?: boolean;
  file?: DiffFile;
  jump?: { side: "old" | "new"; start: number; end: number } | null;
}) {
  const [selection, select] = useState<DiffSelection | null>(null);
  return <ReviewDiff file={file} selectable={!file.binary} floating={false} tapRange={tapRange}
    selection={selection} onSelect={select} onProblem={announce} onAction={action} actionLabel="Comment"
    marks={[{ side: "old", start: 3, end: 4, id: "c1", number: 1 }]} active="c1" onMark={marked}
    jump={jump} onJumped={jumped} />;
}

const sideLine = (side: "old" | "new", number: number) => host.querySelector<HTMLElement>(`[data-review-diff-side="${side}"][data-review-diff-line="${number}"]`)!;
const selected = () => [...host.querySelectorAll<HTMLElement>("[data-review-selected]")].map(line => `${line.dataset.reviewDiffSide}:${line.textContent}`);
const mouse = (node: HTMLElement, type: string, options?: MouseEventInit) => node.dispatchEvent(new MouseEvent(type, { bubbles: true, ...options }));
const key = (node: HTMLElement, code: string, options?: KeyboardEventInit) => node.dispatchEvent(new KeyboardEvent("keydown", { key: code, bubbles: true, ...options }));

it("renders one plain-text file, marks the side and jumps to the comment location", async () => {
  await act(async () => root.render(<Viewer jump={{ side: "old", start: 3, end: 4 }} />));
  expect(host.textContent).toContain("+<img src=x>");
  expect(host.querySelector("img")).toBeNull();
  expect(sideLine("old", 3).hasAttribute("data-review-commented")).toBe(true);
  expect(sideLine("old", 4).hasAttribute("data-review-active")).toBe(true);
  expect(sideLine("new", 3).hasAttribute("data-review-commented")).toBe(false);
  expect(document.activeElement).toBe(sideLine("old", 3));
  expect(jumped).toHaveBeenCalledOnce();
  await act(async () => host.querySelector<HTMLElement>('[data-review-mark="c1"]')!.click());
  expect(marked).toHaveBeenCalledWith("c1");
});

it("selects and extends by click or drag, refusing cross-side and cross-hunk ranges", async () => {
  await act(async () => root.render(<Viewer />));
  await act(async () => sideLine("old", 3).click());
  expect(selected()).toEqual(["old:3"]);
  await act(async () => mouse(sideLine("old", 2), "click", { shiftKey: true }));
  expect(selected()).toEqual(["old:2", "old:3"]);
  await act(async () => mouse(sideLine("new", 3), "click", { shiftKey: true }));
  expect(announce).toHaveBeenLastCalledWith("diffSelectionBoundary");
  expect(selected()).toEqual([]);
  await act(async () => {
    mouse(sideLine("new", 4), "mousedown");
    mouse(sideLine("new", 2), "mousemove");
    mouse(sideLine("new", 2), "mouseup");
  });
  expect(selected()).toEqual(["new:2", "new:3", "new:4"]);
  await act(async () => {
    mouse(sideLine("new", 25), "mousedown");
    mouse(sideLine("new", 4), "mousemove");
    mouse(sideLine("new", 4), "mouseup");
  });
  expect(announce).toHaveBeenLastCalledWith("diffSelectionBoundary");
});

it("moves a roving keyboard tab stop, selects with Shift and submits a quoted range", async () => {
  await act(async () => root.render(<Viewer />));
  expect(sideLine("old", 2).tabIndex).toBe(0);
  await act(async () => key(sideLine("old", 2), "ArrowRight"));
  expect(document.activeElement).toBe(sideLine("new", 2));
  expect(sideLine("old", 2).tabIndex).toBe(-1);
  await act(async () => key(sideLine("new", 2), "ArrowDown", { shiftKey: true }));
  expect(selected()).toEqual(["new:2", "new:3"]);
  expect(sideLine("new", 3).getAttribute("aria-pressed")).toBe("true");
  await act(async () => key(sideLine("new", 3), "Enter"));
  expect(action).toHaveBeenCalledWith(expect.objectContaining({ path: textFile.path, side: "new", start: 2, end: 3, quote: "initial\n<img src=x>" }));
  await act(async () => key(sideLine("new", 3), "Escape"));
  expect(selected()).toEqual([]);
  expect(sideLine("new", 3).getAttribute("aria-pressed")).toBe("false");
});

it("shows a 200-file, approximately 1 MiB snapshot with only the open patch in the DOM", async () => {
  const files: DiffFile[] = Array.from({ length: 200 }, (_, i) => ({
    path: `src/file-${i}.txt`, status: "added", binary: false,
    patch: `@@ -0,0 +1 @@\n+diff-${i}: ${"x".repeat(5200)}\n`,
  }));
  function Snapshot() {
    const [file, select] = useState(files[0]!);
    return <>
      <DiffFileList files={files} selectedPath={file.path} onSelect={path => select(files.find(item => item.path === path)!)} commentCounts={new Map()} />
      <Viewer key={file.path} file={file} />
    </>;
  }
  await act(async () => root.render(<Snapshot />));
  expect(host.querySelectorAll("[data-review-diff-file]")).toHaveLength(200);
  expect(host.querySelectorAll("[data-review-diff-line]")).toHaveLength(1);
  expect(host.querySelector("[data-review-diff] code")!.textContent).toContain("+diff-0:");
  expect(host.textContent).not.toContain("+diff-199:");
  await act(async () => host.querySelector<HTMLElement>('[data-review-diff-file="src/file-199.txt"]')!.click());
  expect(host.querySelectorAll("[data-review-diff-line]")).toHaveLength(1);
  expect(host.querySelector("[data-review-diff] code")!.textContent).toContain("+diff-199:");
  expect(host.textContent).not.toContain("+diff-0:");
});

it("completes a range with two taps and defaults to line wrapping at phone width", async () => {
  const matchMedia = vi.fn(() => ({ matches: true, addEventListener: vi.fn(), removeEventListener: vi.fn() }));
  vi.stubGlobal("matchMedia", matchMedia);
  try {
    await act(async () => root.render(<Viewer tapRange />));
    const checkbox = host.querySelector<HTMLInputElement>("[data-review-diff-wrap]")!;
    expect(checkbox.checked).toBe(true);
    await act(async () => checkbox.click());
    expect(host.querySelector("[data-review-diff]")!.hasAttribute("data-wrap")).toBe(false);
    await act(async () => sideLine("old", 4).click());
    await act(async () => sideLine("old", 2).click());
    expect(selected()).toEqual(["old:2", "old:3", "old:4"]);
    await act(async () => sideLine("old", 3).click());
    expect(selected()).toEqual(["old:3"]);
  } finally { vi.unstubAllGlobals(); }
});

it("supports touch on a wide display and keeps an interrupted tap from extending a keyboard range", async () => {
  await act(async () => root.render(<Viewer />));
  const tap = (line: HTMLElement) => {
    const event = new Event("pointerdown", { bubbles: true });
    Object.defineProperty(event, "pointerType", { value: "touch" });
    line.dispatchEvent(event);
    line.click();
  };
  await act(async () => tap(sideLine("new", 2)));
  await act(async () => tap(sideLine("new", 4)));
  expect(selected()).toEqual(["new:2", "new:3", "new:4"]);
  await act(async () => tap(sideLine("old", 2)));
  await act(async () => key(sideLine("old", 2), "ArrowDown", { shiftKey: true }));
  expect(selected()).toEqual(["old:2", "old:3"]);
  await act(async () => tap(sideLine("old", 4)));
  expect(selected()).toEqual(["old:4"]);
});

it.each([
  ["binary", "diffBinary"], ["file_limit", "diffFileLimit"],
  ["response_limit", "diffResponseLimit"], ["non_utf8", "diffNonUtf8"],
] as const)("explains the %s omission with no selectable line numbers", async (omitted, label) => {
  await act(async () => root.render(<Viewer file={{ ...otherFile, omitted }} />));
  expect(host.textContent).toContain(rt(label));
  expect(host.querySelector("[data-review-diff-line]")).toBeNull();
});

it("shows status, counts and selection, and searches file paths when there are more than ten", async () => {
  const files = [textFile, otherFile, ...Array.from({ length: 9 }, (_, i) => ({ ...otherFile, path: `file-${i}` }))];
  const choose = vi.fn();
  const list = (shown: DiffFile[]) => <DiffFileList files={shown} selectedPath={textFile.path}
    onSelect={choose} commentCounts={new Map([[textFile.path, 3]])} />;
  await act(async () => root.render(list(files.slice(0, 10))));
  expect(host.querySelector("[data-review-diff-search]")).toBeNull();
  await act(async () => root.render(list(files)));
  const current = host.querySelector<HTMLElement>(`[data-review-diff-file="${textFile.path}"]`)!;
  expect(current.getAttribute("aria-current")).toBe("true");
  expect(current.textContent).toContain(rt("diffChangedLines", { count: 4 }));
  expect(current.textContent).toContain(rt("diffFileComments", { count: 3 }));
  expect(current.textContent).toContain(rt("diffFileModified"));
  const search = host.querySelector<HTMLInputElement>("[data-review-diff-search]")!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(search, "ICON.PNG");
    search.dispatchEvent(new Event("input", { bubbles: true }));
  });
  const options = host.querySelectorAll<HTMLElement>("[data-review-diff-file]");
  expect([...options].map(option => option.dataset.reviewDiffFile)).toEqual([otherFile.path]);
  await act(async () => options[0]!.click());
  expect(choose).toHaveBeenCalledWith(otherFile.path);
});
