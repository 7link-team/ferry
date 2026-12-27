import { describe, expect, it } from "vitest";
import { addEarlier, readEarlier, withEarlier } from "./history-pages";

const m = (id: string) => ({ id });

describe("history pages", () => {
  it("keeps the newest page unchanged until earlier pages load", () => {
    const latest = { messages: [m("300")], turns: [m("7")], has_earlier: true };
    expect(withEarlier(latest, undefined)).toBe(latest);
  });

  it("puts earlier pages in front and reports whether more remain", () => {
    let earlier = addEarlier(undefined, { messages: [m("150"), m("200")], turns: [m("5")], has_earlier: true });
    earlier = addEarlier(earlier, { messages: [m("90"), m("100")], turns: [m("4"), m("5")], has_earlier: false });
    const merged = withEarlier({ messages: [m("250"), m("300")], turns: [m("5"), m("7")], has_earlier: true }, earlier);
    expect(merged.messages.map((x) => x.id)).toEqual(["90", "100", "150", "200", "250", "300"]);
    expect(merged.turns.map((x) => x.id)).toEqual(["4", "5", "7"]);
    expect(merged.has_earlier).toBe(false);
  });

  it("drops earlier copies of messages the newest page already has", () => {
    const earlier = addEarlier(undefined, { messages: [m("99"), m("100")], turns: [], has_earlier: false });
    const merged = withEarlier({ messages: [m("100"), m("101")], turns: [] }, earlier);
    expect(merged.messages.map((x) => x.id)).toEqual(["99", "100", "101"]);
  });
});

it("preserves the loaded bridge when a refreshed newest page shrinks", () => {
  const prior = { messages: [m("98"), m("99"), m("100")], turns: [m("7")], has_earlier: true };
  const latest = { messages: [m("101")], turns: [m("8")], has_earlier: true };
  const merged = withEarlier(latest, undefined, prior);
  expect(merged.messages.map((x) => x.id)).toEqual(["98", "99", "100", "101"]);
  expect(merged.turns.map((x) => x.id)).toEqual(["7", "8"]);
  expect(merged.has_earlier).toBe(true);
});

it.each([[[]], [["102"]], [["100", "99"]]])("stops at an empty or non-advancing page (%j)", async (ids) => {
  const requests: string[] = [];
  const result = await readEarlier("102", new AbortController().signal, async before => {
    requests.push(before);
    return { messages: ids.length ? ids.map(m) : [], turns: [], has_earlier: true };
  }, () => true);
  expect(requests).toEqual(["102"]);
  expect(result?.pages).toBeUndefined();
});

it("discards a response that arrives after cancellation", async () => {
  const request = new AbortController();
  const result = await readEarlier("102", request.signal, async () => {
    request.abort();
    return { messages: [m("101")], turns: [], has_earlier: true };
  }, () => true);
  expect(result).toBeUndefined();
});
