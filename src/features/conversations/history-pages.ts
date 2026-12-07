// The room detail returns only its newest page of messages; older pages are
// fetched on request and kept here so polling refreshes don't drop them.
export interface EarlierPages<M, T> {
  messages: M[];
  turns: T[];
  hasEarlier: boolean;
}

type Paged<M, T> = { messages: M[]; turns: T[]; has_earlier?: boolean };

const merge = <V extends { id: string }>(older: V[], newer: V[]) => {
  const seen = new Set(newer.map((item) => item.id));
  return [...older.filter((item) => !seen.has(item.id)), ...newer];
};

/** Adds the loaded earlier pages in front of a fresh newest page. */
export function withEarlier<
  M extends { id: string },
  T extends { id: string },
  D extends Paged<M, T>,
>(latest: D, earlier: EarlierPages<M, T> | undefined): D {
  if (!earlier) return latest;
  // Ids are increasing numbers serialized as strings.
  const newest = latest.messages[0]?.id;
  const before = (id: string) =>
    !newest || id.length < newest.length || (id.length === newest.length && id < newest);
  return {
    ...latest,
    messages: merge(earlier.messages.filter((m) => before(m.id)), latest.messages),
    turns: merge(earlier.turns, latest.turns),
    has_earlier: earlier.hasEarlier,
  };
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
