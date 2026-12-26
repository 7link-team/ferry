// The room detail returns only its newest page of messages; older pages are
// fetched on request and kept here so polling refreshes don't drop them.
export interface EarlierPages<M, T> {
  messages: M[];
  turns: T[];
  hasEarlier: boolean;
}

type Paged<M, T> = { messages: M[]; turns: T[]; has_earlier?: boolean };

export const beforeMessage = (id: string, before: string) =>
  id.length < before.length || (id.length === before.length && id < before);

const merge = <V extends { id: string }>(older: V[], newer: V[]) => {
  const seen = new Set(newer.map((item) => item.id));
  return [...older.filter((item) => !seen.has(item.id)), ...newer];
};

/** Adds the loaded earlier pages in front of a fresh newest page. */
export function withEarlier<
  M extends { id: string },
  T extends { id: string },
  D extends Paged<M, T>,
>(latest: D, earlier: EarlierPages<M, T> | undefined, previous?: Paged<M, T>): D {
  const first = latest.messages[0]?.id;
  if (!first || (latest.has_earlier === false && !earlier)) return latest;
  const retained = merge(earlier?.messages ?? [], previous?.messages ?? [])
    .filter((message) => beforeMessage(message.id, first));
  if (!retained.length && !earlier) return latest;
  // Re-sort retained rows because the previous newest page can overlap an
  // earlier page, and a refresh can move the newest page boundary.
  retained.sort((a, b) => beforeMessage(a.id, b.id) ? -1 : 1);
  return {
    ...latest,
    messages: [...retained, ...latest.messages],
    turns: merge(merge(earlier?.turns ?? [], previous?.turns ?? []), latest.turns),
    has_earlier: earlier?.hasEarlier ?? previous?.has_earlier ?? latest.has_earlier,
  };
}

/** Reject a repeated, reversed or stalled cursor before requesting another page. */
function earlierCursor(page: Paged<{ id: string }, unknown>, before: string) {
  const ids = page.messages.map((message) => message.id);
  if (ids.some((id, index) => !beforeMessage(id, ids[index + 1] ?? before))) {
    return undefined;
  }
  return ids[0];
}

/** Walk backwards while the caller still needs older messages. */
export async function readEarlier<M extends { id: string }, T extends { id: string }>(
  before: string,
  signal: AbortSignal,
  fetch: (before: string, signal: AbortSignal) => Promise<Paged<M, T>>,
  shouldContinue: (oldest: string, page: Paged<M, T>) => boolean,
) {
  let pages: EarlierPages<M, T> | undefined;
  while (!signal.aborted) {
    const page = await fetch(before, signal);
    if (signal.aborted) return;
    const oldest = earlierCursor(page, before);
    if (!oldest && (page.has_earlier || page.messages.length)) {
      return { pages, stalled: before };
    }
    pages = addEarlier(pages, page);
    if (!oldest || !page.has_earlier || !shouldContinue(oldest, page)) {
      return { pages, stalled: undefined };
    }
    before = oldest;
  }
}

/** Records a fetched earlier page in front of those already loaded. */
export function addEarlier<M extends { id: string }, T extends { id: string }>(
  loaded: EarlierPages<M, T> | undefined,
  page: Paged<M, T>,
): EarlierPages<M, T> {
  return {
    messages: merge(page.messages, loaded?.messages ?? []),
    turns: merge(page.turns, loaded?.turns ?? []),
    hasEarlier: !!page.has_earlier,
  };
}
