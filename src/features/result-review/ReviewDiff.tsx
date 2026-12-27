import { memo, useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type CSSProperties, type KeyboardEvent, type MouseEvent } from "react";
import { MessageSquarePlus } from "lucide-react";
import { useCommonTranslation } from "../../shared/i18n/i18n";
import { Button } from "../../shared/ui/button";
import { usePhone } from "../../shared/ui/use-phone";
import { LIMITS, rt, type AnchorRange, type DiffFile } from "./api";
import { diffSelection, indexPatch, nearestSide, type DiffPoint, type DiffSelection, type DiffSelectionProblem } from "./diff-selection";
import type { Mark } from "./ReviewContent";
import { parseUnifiedPatch, type DiffSide, type PatchHunk, type PatchRow } from "./unified-patch";
import "./review-diff.css";

export type { DiffSelection } from "./diff-selection";
export interface DiffMark extends Mark { side: DiffSide }
type DiffJump = Pick<AnchorRange, "side" | "start" | "end">;

const LINE = "[data-review-diff-line]";
const CHUNK = 100;
const sides = ["old", "new"] as const;
const atLine = (target: EventTarget | null) => target instanceof Element ? target.closest<HTMLElement>(LINE) : null;
const sideOf = (node: HTMLElement) => node.dataset.reviewDiffSide as DiffSide;
const lineOf = (node: HTMLElement) => Number(node.dataset.reviewDiffLine);
/** The browser lays out only the groups of rows near the screen. */
const chunks = (rows: PatchRow[]) => Array.from({ length: Math.ceil(rows.length / CHUNK) }, (_, i) => rows.slice(i * CHUNK, (i + 1) * CHUNK));
const marksAt = (marks: DiffMark[]) => {
  const result: Record<DiffSide, Map<number, DiffMark[]>> = { old: new Map(), new: new Map() };
  for (const mark of marks) {
    const list = result[mark.side].get(mark.start) ?? [];
    list.push(mark);
    result[mark.side].set(mark.start, list);
  }
  return result;
};

const DiffRows = memo(function DiffRows({ hunks, markStarts, selectable }: {
  hunks: PatchHunk[];
  markStarts: ReturnType<typeof marksAt>;
  selectable: boolean;
}) {
  useCommonTranslation();
  const gutter = (row: PatchRow, side: DiffSide) => {
    const line = row[side];
    const here = line === undefined ? undefined : markStarts[side].get(line);
    return <div key={side} className="review-diff-gutter">
      {line !== undefined && <>
        <span data-review-diff-line={line} data-review-diff-side={side} role={selectable ? "button" : undefined}
          aria-pressed={selectable ? false : undefined}
          aria-label={rt(side === "old" ? "diffOldLine" : "diffNewLine", { line })}>{line}</span>
        {here && <button type="button" data-review-mark={here[0]!.id}
          aria-label={rt("openComments", { numbers: here.map(mark => mark.number).join(", ") })}>
          <span>{here[0]!.number}{here.length > 1 && "+"}</span>
        </button>}
      </>}
    </div>;
  };
  return hunks.map((hunk, index) => <div key={index}>
    <div className="review-diff-header">{hunk.header}</div>
    {chunks(hunk.rows).map((rows, chunk) => <div key={chunk} className="review-diff-chunk" style={{ "--rows": rows.length } as CSSProperties}>
      {rows.map((row, line) => <div key={line} className="review-diff-row" data-diff-prefix={row.prefix}>
        {sides.map(side => gutter(row, side))}<code>{row.prefix}{row.text}</code>
      </div>)}
    </div>)}
  </div>);
});

function unavailablePatch(file: DiffFile) {
  switch (file.omitted) {
    case "binary": return "diffBinary";
    case "file_limit": return "diffFileLimit";
    case "response_limit": return "diffResponseLimit";
    case "non_utf8": return "diffNonUtf8";
    default: return file.binary ? "diffBinary" : "diffNoPatch";
  }
}

export function ReviewDiff({ file, selectable, tapRange, floating, selection, onSelect, onProblem, actionLabel, onAction, marks, active, onMark, jump, onJumped }: {
  file: DiffFile;
  selectable: boolean;
  tapRange: boolean;
  floating: boolean;
  selection: DiffSelection | null;
  onSelect: (selection: DiffSelection | null) => void;
  onProblem: (problem: DiffSelectionProblem | "") => void;
  actionLabel: string;
  onAction: (selection: DiffSelection) => void;
  marks: DiffMark[];
  active: string;
  onMark: (id: string) => void;
  jump: DiffJump | null;
  onJumped: () => void;
}) {
  const phone = usePhone();
  const [wrapSetting, setWrap] = useState<boolean | null>(null);
  const wrap = wrapSetting ?? phone;
  const id = useId();
  const scroller = useRef<HTMLDivElement>(null);
  const frame = useRef<HTMLDivElement>(null);
  const elements = useRef({ old: new Map<number, HTMLElement>(), new: new Map<number, HTMLElement>() });
  const painted = useRef(new Map<string, Set<HTMLElement>>());
  const focused = useRef<HTMLElement | null>(null);
  const touchTarget = useRef<HTMLElement | null>(null);
  const tapStart = useRef<DiffPoint | null>(null);
  const drag = useRef<{ from: HTMLElement; to: HTMLElement | null } | null>(null);
  const suppressClick = useRef(false);
  const [pointed, setPointed] = useState<HTMLElement | null>(null);
  const [actionTop, setActionTop] = useState<number | null>(null);
  const patch = file.binary || file.omitted ? undefined : file.patch;
  const hunks = useMemo(() => parseUnifiedPatch(patch ?? ""), [patch]);
  const index = useMemo(() => indexPatch(hunks), [hunks]);
  const markStarts = useMemo(() => marksAt(marks), [marks]);

  const focusable = (element: HTMLElement | undefined, move: boolean) => {
    if (!element) return;
    if (focused.current && focused.current !== element) focused.current.tabIndex = -1;
    focused.current = element;
    element.tabIndex = 0;
    if (move) element.focus({ preventScroll: true });
  };
  const elementAt = (point: DiffPoint | undefined) => point && elements.current[point.side].get(point.line);
  const pointOf = (node: HTMLElement) => index.byLine[sideOf(node)].get(lineOf(node))!;

  useLayoutEffect(() => {
    elements.current.old.clear();
    elements.current.new.clear();
    const previous = focused.current;
    focused.current = null;
    let first: HTMLElement | undefined;
    for (const line of scroller.current?.querySelectorAll<HTMLElement>(LINE) ?? []) {
      elements.current[sideOf(line)].set(lineOf(line), line);
      first ??= line;
      if (selectable) line.tabIndex = -1;
      else line.removeAttribute("tabindex");
    }
    if (selectable) focusable(previous && scroller.current?.contains(previous) ? previous : first, false);
    setPointed(null);
    touchTarget.current = null;
    tapStart.current = null;
    drag.current = null;
  }, [hunks, selectable]);

  useLayoutEffect(() => {
    const paint = (name: string, ranges: DiffJump[]) => {
      const wanted = new Set<HTMLElement>();
      for (const range of ranges) {
        const last = Math.min(range.end, range.start + LIMITS.lines - 1);
        for (let line = range.start; line <= last; line++) {
          const element = elements.current[range.side].get(line);
          if (element) wanted.add(element);
        }
      }
      for (const element of painted.current.get(name) ?? []) {
        if (wanted.has(element)) continue;
        element.removeAttribute(name);
        if (name === "data-review-selected" && selectable) element.setAttribute("aria-pressed", "false");
      }
      for (const element of wanted) {
        element.setAttribute(name, "");
        if (name === "data-review-selected" && selectable) element.setAttribute("aria-pressed", "true");
      }
      painted.current.set(name, wanted);
    };
    paint("data-review-commented", marks);
    paint("data-review-active", marks.filter(mark => mark.id === active));
    paint("data-review-selected", selection ? [selection] : []);
    if (!selection) tapStart.current = null;
  }, [marks, active, selection, hunks, selectable]);

  useEffect(() => {
    if (!jump) return;
    const target = elements.current[jump.side].get(jump.start);
    target?.scrollIntoView?.({ block: "center", inline: "nearest" });
    if (selectable) focusable(target, true);
    onJumped();
  }, [jump, hunks]);

  const target = selection ? elements.current[selection.side].get(selection.end) : pointed;
  const measureAction = () => {
    if (!floating || !selectable || !target?.isConnected || !scroller.current || !frame.current) {
      setActionTop(null);
      return;
    }
    const position = target.getBoundingClientRect();
    const visible = scroller.current.getBoundingClientRect();
    const top = position.top - frame.current.getBoundingClientRect().top;
    setActionTop(position.bottom > visible.top && position.top < visible.bottom ? top : null);
  };
  useLayoutEffect(measureAction, [target, floating, selectable, wrap]);

  const pick = (from: DiffPoint, to: DiffPoint, action = false) => {
    const result = diffSelection(file.path, index, from, to);
    if (typeof result === "string") {
      tapStart.current = null;
      onSelect(null);
      onProblem(result);
    } else {
      onProblem("");
      if (action) onAction(result);
      else onSelect(result);
    }
  };
  const selectAt = (line: HTMLElement, shift: boolean, rangeByTap: boolean) => {
    focusable(line, true);
    const point = pointOf(line);
    if (shift && selection) {
      tapStart.current = null;
      pick({ ...selection, line: selection.from.start }, point);
    } else {
      const from = rangeByTap ? tapStart.current : null;
      tapStart.current = rangeByTap && !from ? point : null;
      pick(from ?? point, point);
    }
  };
  const click = (event: MouseEvent) => {
    const fromTouch = touchTarget.current;
    touchTarget.current = null;
    const marker = (event.target instanceof Element ? event.target.closest<HTMLElement>("[data-review-mark]") : null)?.dataset.reviewMark;
    if (marker) { onMark(marker); return; }
    if (suppressClick.current) { suppressClick.current = false; return; }
    const line = atLine(event.target);
    if (selectable && line) selectAt(line, event.shiftKey, tapRange || fromTouch === line);
  };
  const press = (event: MouseEvent) => {
    suppressClick.current = false;
    const line = atLine(event.target);
    if (!selectable || !line || event.button !== 0 || event.shiftKey) return;
    drag.current = { from: line, to: null };
    event.preventDefault();
  };
  const move = (event: MouseEvent) => {
    const line = atLine(event.target);
    if (!line) return;
    setPointed(line);
    if (drag.current && line !== drag.current.from) drag.current.to = line;
  };
  const release = (event: MouseEvent) => {
    const gesture = drag.current;
    drag.current = null;
    if (!gesture?.to) return;
    const last = atLine(event.target) ?? gesture.to;
    suppressClick.current = true;
    tapStart.current = null;
    focusable(last, true);
    pick(pointOf(gesture.from), pointOf(last));
  };
  const key = (event: KeyboardEvent) => {
    if (event.key === "Escape" && selection) {
      event.stopPropagation();
      tapStart.current = null;
      onSelect(null);
      return;
    }
    const line = atLine(event.target);
    if (!selectable || !line || event.altKey || event.ctrlKey || event.metaKey) return;
    const point = pointOf(line);
    const points = index.points[point.side];
    if (event.key === "Enter" || event.key === " ") {
      event.preventDefault();
      tapStart.current = null;
      if (selection?.side === point.side && point.line >= selection.start && point.line <= selection.end) onAction(selection);
      else pick(point, point, true);
      return;
    }
    const navigation: Record<string, () => typeof point | undefined> = {
      ArrowUp: () => points[point.index - 1],
      ArrowDown: () => points[point.index + 1],
      Home: () => points[0],
      End: () => points.at(-1),
      ArrowLeft: () => nearestSide(index.points.old, point.row),
      ArrowRight: () => nearestSide(index.points.new, point.row),
    };
    const next = navigation[event.key]?.();
    const element = elementAt(next);
    if (!next || !element) return;
    event.preventDefault();
    focusable(element, true);
    element.scrollIntoView?.({ block: "nearest", inline: "nearest" });
    if (event.shiftKey) {
      tapStart.current = null;
      pick(selection ? { ...selection, line: selection.from.start } : point, next);
    }
  };

  return <div ref={frame} className="review-diff-frame" onMouseLeave={() => { setPointed(null); drag.current = null; }}>
    <div className="review-diff-toolbar">
      <p className="line-clamp-2 min-w-0 text-sm font-medium [overflow-wrap:anywhere]" dir="auto" title={file.path}>{file.path}</p>
      {patch && <label className="flex min-h-11 items-center gap-2 text-sm text-muted-foreground">
        <input type="checkbox" checked={wrap} onChange={event => setWrap(event.target.checked)} data-review-diff-wrap />
        {rt("diffWrap")}
      </label>}
    </div>
    <div ref={scroller} className="review-diff-scroll" data-review-content data-review-diff data-wrap={wrap || undefined}
      data-selectable={selectable && hunks.length > 0 || undefined} role="group" aria-label={rt("content")}
      aria-describedby={selectable && hunks.length ? id : undefined} tabIndex={patch && (!wrap || !selectable) ? 0 : undefined}
      onClick={click} onMouseDown={press} onMouseMove={move} onMouseUp={release} onKeyDown={key} onScroll={measureAction}
      onPointerDown={event => { touchTarget.current = event.pointerType === "touch" ? atLine(event.target) : null; }}
      onPointerCancel={() => { touchTarget.current = null; }}
      onFocus={event => { const line = atLine(event.target); if (line) setPointed(line); }}>
      {selectable && hunks.length > 0 && <p id={id} className="sr-only">{rt("diffSelectHelp")}</p>}
      {patch ? <div className="review-diff-code" dir="ltr">
        {hunks.length ? <DiffRows hunks={hunks} markStarts={markStarts} selectable={selectable} /> : <code className="block p-2">{patch}</code>}
      </div> : <p className="px-2 py-4 text-sm text-muted-foreground">{rt(unavailablePatch(file))}</p>}
    </div>
    {actionTop !== null && target && <Button size="sm" data-review-add className="review-diff-action shadow-md"
      style={{ top: actionTop }} onClick={() => {
        if (selection) onAction(selection);
        else { const point = pointOf(target); pick(point, point, true); }
      }}><MessageSquarePlus aria-hidden />{actionLabel}</Button>}
  </div>;
}
