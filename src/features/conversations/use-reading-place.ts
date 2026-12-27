import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { beforeMessage } from "./history-pages";
import { followsScroll, savePlace, type ReadingPlace, type ReadingScope } from "./reading-place";

const messageRow = "[data-message-id]:not([data-retracted-message])";
const rows = (node: HTMLElement) => node.querySelectorAll<HTMLElement>(messageRow);

export function useReadingPlace(
  scope: ReadingScope | undefined,
  start: ReadingPlace | undefined,
  unread: string | undefined,
  ready: boolean,
  active: boolean,
  incoming: string,
) {
  const scroll = useRef<HTMLDivElement>(null);
  const content = useRef<HTMLDivElement>(null);
  const initialized = useRef(false);
  const follow = useRef(true);
  const anchor = useRef<ReadingPlace>(undefined);
  const position = useRef(0);
  const seen = useRef(incoming);
  const unsaved = useRef<{ scope: ReadingScope; place: ReadingPlace; timer: ReturnType<typeof setTimeout> }>(undefined);
  const [following, setFollowing] = useState(true);
  const [newBelow, setNewBelow] = useState(false);

  function setFollow(next: boolean) {
    follow.current = next;
    setFollowing(next);
    if (next) setNewBelow(false);
  }

  function capture(node: HTMLDivElement) {
    position.current = node.scrollTop;
    if (!node.clientHeight) return;
    const top = node.getBoundingClientRect().top;
    const messages = rows(node);
    let low = 0, high = messages.length;
    while (low < high) {
      const middle = (low + high) >>> 1;
      if (messages[middle]!.getBoundingClientRect().bottom > top) high = middle;
      else low = middle + 1;
    }
    const row = low > 0 && (messages[low]?.getBoundingClientRect().top ?? Infinity) >= top + node.clientHeight
      ? messages[low - 1] : messages[low];
    if (!row) return;
    const place = {
      messageId: row.dataset.messageId!,
      offset: row.getBoundingClientRect().top - top,
      following: follow.current,
    };
    const previous = anchor.current;
    anchor.current = place;
    if (scope && (place.messageId !== previous?.messageId ||
        place.offset !== previous.offset || place.following !== previous.following)) {
      // Storage is synchronous: a moving finger must not wait for it.
      clearTimeout(unsaved.current?.timer);
      unsaved.current = { scope, place, timer: setTimeout(store, 200) };
    }
  }

  function store() {
    const pending = unsaved.current;
    if (!pending) return;
    clearTimeout(pending.timer);
    unsaved.current = undefined;
    savePlace(pending.scope, pending.place);
  }

  useEffect(() => {
    window.addEventListener("pagehide", store);
    return () => {
      window.removeEventListener("pagehide", store);
      store();
    };
  }, []);

  function align(node: HTMLDivElement) {
    if (follow.current) {
      const end = node.scrollHeight - node.clientHeight;
      if (end - node.scrollTop > 0.5) node.scrollTop = end;
    } else if (anchor.current) {
      const { messageId, offset } = anchor.current;
      const exact = node.querySelector<HTMLElement>(`[data-message-id="${messageId}"]:not([data-retracted-message])`);
      const messages = exact ? [] : [...rows(node)];
      const row = exact ?? messages.find(item => !beforeMessage(item.dataset.messageId!, messageId)) ?? messages.at(-1);
      if (row) {
        const box = row.getBoundingClientRect();
        const height = box.bottom - box.top;
        if (height > 0) {
          const delta = box.top - node.getBoundingClientRect().top - (exact ? offset : 0);
          if (Math.abs(delta) > 0.5) node.scrollTop += delta;
        }
      }
    }
    position.current = node.scrollTop;
  }

  useLayoutEffect(() => {
    const node = scroll.current;
    if (!ready || !node || !active) return;
    if (!initialized.current) {
      initialized.current = true;
      anchor.current = start?.following === false ? start :
        !start && unread ? { messageId: unread, offset: 0, following: false } : undefined;
      setFollow(!anchor.current);
      seen.current = incoming;
      align(node);
      // Store the actual visible row, including when the target was clamped.
      anchor.current = undefined;
      capture(node);
    } else {
      align(node);
      if (seen.current !== incoming) {
        seen.current = incoming;
        if (!follow.current && !newBelow) setNewBelow(true);
      }
    }
  });

  useLayoutEffect(() => {
    const node = scroll.current, body = content.current;
    if (!ready || !active || !node || !body || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(() => align(node));
    observer.observe(node);
    observer.observe(body);
    return () => observer.disconnect();
  }, [ready, active]);

  function onScroll() {
    const node = scroll.current;
    if (!active || !initialized.current || !node || node.scrollTop === position.current) return;
    const end = node.scrollHeight - node.clientHeight;
    // A layout change can clamp scrollTop before ResizeObserver runs.
    if (position.current > end && Math.abs(node.scrollTop - end) <= 1) return;
    setFollow(followsScroll(position.current, node.scrollTop, end - node.scrollTop, follow.current));
    capture(node);
  }

  function pause() {
    const node = scroll.current;
    if (!active || !initialized.current || !node) return;
    setFollow(false);
    capture(node);
  }

  function resume() {
    const node = scroll.current;
    if (!node) return;
    setFollow(true);
    align(node);
    if (active && initialized.current) capture(node);
  }

  function recordPosition() {
    if (!active || !initialized.current || !scroll.current) return;
    capture(scroll.current);
  }

  return { scroll, content, follow, following, newBelow, onScroll, pause, resume, recordPosition };
}
