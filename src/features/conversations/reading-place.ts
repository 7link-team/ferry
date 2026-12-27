import { beforeMessage } from "./history-pages";

export interface ReadingPlace {
  messageId: string;
  offset: number;
  following: boolean;
}

export type ReadingScope = readonly [account: string, workspace: string, conversation: string];
type Entry = [ReadingScope, ReadingPlace];
type StorageName = "localStorage" | "sessionStorage";
export const READING_PLACE_KEY = "conversation-reading-places";
export const READING_PLACE_LIMIT = 100;
const stores = ["localStorage", "sessionStorage"] as const;

function valid(entry: unknown): entry is Entry {
  if (!Array.isArray(entry) || entry.length !== 2) return false;
  const [scope, place] = entry;
  return Array.isArray(scope) && scope.length === 3
    && scope.every(part => typeof part === "string" && part.length > 0)
    && !!place && typeof place.messageId === "string" && /^\d+$/.test(place.messageId)
    && Number.isFinite(place.offset) && typeof place.following === "boolean";
}

function read(store: StorageName): Entry[] {
  try {
    const entries: unknown = JSON.parse(window[store].getItem(READING_PLACE_KEY) ?? "[]");
    return Array.isArray(entries) ? entries.slice(0, READING_PLACE_LIMIT).filter(valid) : [];
  } catch {
    return [];
  }
}

function write(store: StorageName, entries: Entry[]) {
  try {
    if (entries.length) window[store].setItem(READING_PLACE_KEY, JSON.stringify(entries.slice(0, READING_PLACE_LIMIT)));
    else window[store].removeItem(READING_PLACE_KEY);
  } catch {
    // Restricted or full storage must not affect reading.
  }
}

const sameScope = (a: ReadingScope, b: ReadingScope) => a.every((part, index) => part === b[index]);

export function readPlace(scope: ReadingScope) {
  const shared = read("localStorage").find(([key]) => sameScope(key, scope));
  // The shared entry also invalidates copies in other tabs when it is removed.
  return shared && (read("sessionStorage").find(([key]) => sameScope(key, scope)) ?? shared)[1];
}

export function savePlace(scope: ReadingScope, place: ReadingPlace) {
  for (const store of stores) {
    write(store, [[scope, place], ...read(store).filter(([key]) => !sameScope(key, scope))]);
  }
}

export function forgetPlaces(remove: (scope: ReadingScope) => boolean) {
  for (const store of stores) {
    const entries = read(store);
    const retained = entries.filter(([scope]) => !remove(scope));
    if (retained.length !== entries.length) write(store, retained);
  }
}

export function followsScroll(previous: number, top: number, remaining: number, following: boolean) {
  if (top < previous) return false;
  if (top === previous) return following;
  return remaining <= 1;
}

export function visibleMessages(panel: HTMLElement, unread: ReadonlySet<string>) {
  const box = panel.getBoundingClientRect();
  const top = Math.max(0, box.top);
  const bottom = Math.min(window.innerHeight, box.bottom);
  const left = Math.max(0, box.left);
  const right = Math.min(window.innerWidth, box.right);
  return [...panel.querySelectorAll<HTMLElement>("[data-message-id]")].flatMap(node => {
    const id = node.dataset.messageId!;
    if (!unread.has(id)) return [];
    const row = node.getBoundingClientRect();
    return row.bottom > Math.max(top, row.top) && row.top < bottom
      && row.right > Math.max(left, row.left) && row.left < right ? [id] : [];
  });
}

/** One mark per person and conversation says how far they have read. It moves to the newest message
 * seen in the open panel; a thread never carries it past something still unread in the conversation. */
export function readMark(visible: string[], unreadElsewhere: string[]) {
  const order = (a: string, b: string) => beforeMessage(a, b) ? -1 : 1;
  const [limit] = [...unreadElsewhere].sort(order);
  return visible.filter(id => limit === undefined || beforeMessage(id, limit)).sort(order).at(-1);
}
