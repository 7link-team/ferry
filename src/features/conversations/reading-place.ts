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
