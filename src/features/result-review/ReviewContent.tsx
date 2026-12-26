import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type KeyboardEvent, type MouseEvent } from "react";
import { MessageSquarePlus } from "lucide-react";
import { Button } from "../../shared/ui/button";
import { RichText } from "../collaboration/RichText";
import { ConversationMarkdown } from "../conversations/ConversationMarkdown";
import { rt } from "./api";
import { extend, select, tap, type Lines, type Selection } from "./selection";
import "./result-review.css";

const BLOCK = "[data-source-start]";
const linesOf = (block: Element): Lines => ({ start: Number(block.getAttribute("data-source-start")), end: Number(block.getAttribute("data-source-end")) });
const inside = (inner: Lines, outer: Lines) => inner.start >= outer.start && inner.end <= outer.end;

export interface Mark extends Lines { id: string; number: number }

/** Parsing a long document is slow; selecting and polling must not repeat it. */
const Rendered = memo(function Rendered({ kind, text, endpoint, docHref }: { kind: string; text: string; endpoint: string; docHref: (id: string) => string }) {
  return kind === "knowledge_doc"
    ? <RichText sourceLines docHref={docHref}>{text}</RichText>
    : <ConversationMarkdown sourceLines endpoint={endpoint}>{text}</ConversationMarkdown>;
});

/** The innermost blocks a line range covers or touches. */
function covering(blocks: Element[], range: Lines): Element[] {
  const touched = blocks.filter(block => { const own = linesOf(block); return own.start <= range.end && own.end >= range.start; });
  return touched.filter(block => inside(linesOf(block), range) || !touched.some(other => other !== block && block.contains(other)));
}

/**
 * Rendered Markdown whose blocks can be selected by mouse, touch or keyboard.
 * One block at a time is in the tab order; the arrow keys move between blocks.
 */
export function ReviewContent({ kind, text, endpoint, docHref, selectable, tapRange, floating, selection, onSelect, actionLabel, onAction, marks, active, onMark, jump, onJumped }: {
  kind: string; text: string; endpoint: string; docHref: (id: string) => string;
  selectable: boolean;
  /** The second tap ends the range, where Shift is not at hand. */
  tapRange: boolean;
  /** Shows the comment button next to the block; otherwise the page has a bar. */
  floating: boolean;
  selection: Selection | null; onSelect: (selection: Selection | null) => void;
  actionLabel: string; onAction: (selection: Selection) => void;
  marks: Mark[]; active: string; onMark: (id: string) => void;
  /** Scroll here once, then report it. */
  jump: Lines | null; onJumped: () => void;
}) {
  const root = useRef<HTMLDivElement>(null);
  const blocks = useRef<HTMLElement[]>([]);
  const dragged = useRef(false);
  const latestHref = useRef(docHref);
  latestHref.current = docHref;
  const stableHref = useCallback((id: string) => latestHref.current(id), []);
  const [pointed, setPointed] = useState<HTMLElement | null>(null);
  const [places, setPlaces] = useState<{ top: number; marks: Mark[] }[]>([]);

  const focusable = (block: HTMLElement | undefined) => {
    for (const other of blocks.current) if (other.tabIndex === 0) other.tabIndex = -1;
    if (block) block.tabIndex = 0;
  };
  useLayoutEffect(() => {
    blocks.current = [...root.current!.querySelectorAll<HTMLElement>(BLOCK)];
    setPointed(null);
    for (const block of blocks.current) if (selectable) block.tabIndex = -1; else block.removeAttribute("tabindex");
    if (selectable) focusable(blocks.current[0]);
  }, [text, kind, selectable]);

  useLayoutEffect(() => {
    const paint = (name: string, targets: Iterable<Element>) => {
      const wanted = new Set(targets);
      for (const block of root.current!.querySelectorAll(`[${name}]`)) if (!wanted.has(block)) block.removeAttribute(name);
      for (const block of wanted) block.setAttribute(name, "");
    };
    paint("data-review-commented", marks.flatMap(mark => covering(blocks.current, mark)));
    paint("data-review-active", marks.filter(mark => mark.id === active).flatMap(mark => covering(blocks.current, mark)));
    paint("data-review-selected", selection ? blocks.current.filter(block => inside(linesOf(block), selection)) : []);
  }, [marks, active, selection, text, selectable]);

  // Markers follow their block; images and diagrams change the height later.
  useLayoutEffect(() => {
    const element = root.current!;
    const measure = () => {
      const origin = element.getBoundingClientRect().top;
      const found = marks.flatMap(mark => {
        const block = covering(blocks.current, mark)[0];
        return block ? [{ top: Math.round(block.getBoundingClientRect().top - origin), mark }] : [];
      }).sort((a, b) => a.top - b.top || a.mark.number - b.mark.number);
      const groups: { top: number; marks: Mark[] }[] = [];
      for (const { top, mark } of found) {
        const last = groups.at(-1);
        if (last && top - last.top < 44) last.marks.push(mark); else groups.push({ top, marks: [mark] });
      }
      setPlaces(groups);
    };
    measure();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, [marks, text]);

  useEffect(() => {
    if (!jump) return;
    const block = covering(blocks.current, jump)[0] as HTMLElement | undefined;
    block?.scrollIntoView?.({ block: "center" });
    if (selectable && block) { focusable(block); block.focus({ preventScroll: true }); }
    onJumped();
  }, [jump]);

  const blockAt = (target: EventTarget | Node | null) => (target instanceof Element ? target : target instanceof Node ? target.parentElement : null)?.closest<HTMLElement>(BLOCK) ?? null;
  const pick = (block: HTMLElement, extendFrom: boolean) => {
    focusable(block);
    block.focus({ preventScroll: true });
    const lines = linesOf(block);
    onSelect(extendFrom && selection ? extend(selection.from, lines) : tapRange ? tap(selection, lines) : select(lines));
  };
  const click = (event: MouseEvent) => {
    if (dragged.current) { dragged.current = false; return; }
    if (!selectable || (event.target as Element).closest("a,button,summary,input,video")) return;
    const block = blockAt(event.target);
    if (block) pick(block, event.shiftKey);
  };
  /** Dragging over text selects every block it touched. */
  const release = () => {
    const picked = window.getSelection();
    if (!selectable || !picked || picked.isCollapsed || !picked.rangeCount) return;
    const range = picked.getRangeAt(0);
    if (!root.current!.contains(range.commonAncestorContainer)) return;
    const first = blockAt(range.startContainer);
    let last = blockAt(range.endContainer);
    // Ending at the very start of a block does not include it.
    if (last && last !== first && range.endOffset === 0) last = blocks.current[blocks.current.indexOf(last) - 1] ?? last;
    if (!first || !last) return;
    dragged.current = true;
    onSelect(extend(linesOf(first), linesOf(last)));
  };
  const key = (event: KeyboardEvent) => {
    if (event.key === "Escape" && selection) { event.stopPropagation(); onSelect(null); return; }
    const block = event.target as HTMLElement;
    const index = selectable ? blocks.current.indexOf(block) : -1;
    if (index < 0 || event.ctrlKey || event.metaKey || event.altKey) return;
    if (event.key === "Enter" || event.key === " ") {
      event.preventDefault();
      const lines = linesOf(block);
      onAction(selection && inside(lines, selection) ? selection : select(lines));
      return;
    }
    const to = { ArrowDown: index + 1, ArrowUp: index - 1, Home: 0, End: blocks.current.length - 1 }[event.key];
    const next = to === undefined ? undefined : blocks.current[to];
    if (!next) return;
    event.preventDefault();
    focusable(next);
    next.focus({ preventScroll: true });
    next.scrollIntoView?.({ block: "nearest" });
    if (event.shiftKey) onSelect(extend(selection?.from ?? linesOf(block), linesOf(next)));
  };

  const target = useMemo(() => {
    if (!selection) return pointed;
    return blocks.current.filter(block => inside(linesOf(block), selection)).at(-1) ?? null;
  }, [selection, pointed]);
  const top = floating && selectable && target?.isConnected ? target.getBoundingClientRect().top - root.current!.getBoundingClientRect().top : null;

  return <div ref={root} className="review-content text-sm leading-relaxed" data-review-content data-selectable={selectable || undefined}
    role="group" aria-label={rt("content")} aria-describedby={selectable ? "review-select-help" : undefined}
    onClick={click} onMouseUp={release} onKeyDown={key}
    onMouseDown={event => { dragged.current = false; if (event.shiftKey && selectable) event.preventDefault(); }}
    onMouseMove={event => { const block = blockAt(event.target); if (block && block !== pointed) setPointed(block); }}
    onMouseLeave={() => setPointed(null)}
    onFocus={event => { const block = blockAt(event.target); if (block) setPointed(block); }}>
    {selectable && <p id="review-select-help" className="sr-only">{rt("selectHelp")}</p>}
    <Rendered kind={kind} text={text} endpoint={endpoint} docHref={stableHref} />
    {places.map(place => <button key={place.marks[0]!.id} type="button" data-review-mark={place.marks[0]!.id}
      onClick={() => onMark(place.marks[0]!.id)} style={{ top: place.top }}
      aria-label={rt("openComments", { numbers: place.marks.map(mark => mark.number).join(", ") })}
      className="absolute left-0 flex h-11 w-10 items-start justify-center rounded-md pt-0.5 outline-none focus-visible:ring-2 focus-visible:ring-ring">
      <span className="inline-flex min-w-6 items-center justify-center rounded-full bg-warning px-1 text-xs font-semibold leading-6 text-warning-foreground tabular-nums">{place.marks[0]!.number}{place.marks.length > 1 && "+"}</span>
    </button>)}
    {top !== null && <Button size="sm" data-review-add className="absolute right-1 z-10 -translate-y-1/2 shadow-md pointer-coarse:min-h-11"
      style={{ top }} onMouseUp={event => event.stopPropagation()} onClick={() => onAction(selection ?? select(linesOf(target!)))}>
      <MessageSquarePlus aria-hidden />{actionLabel}
    </Button>}
  </div>;
}
