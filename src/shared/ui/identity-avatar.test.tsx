import { act } from "react";
import { createRoot } from "react-dom/client";
import { renderToStaticMarkup } from "react-dom/server";
import { expect, it, vi } from "vitest";
import { AvatarEditor, IdentityAvatar, SEED_VERSION, avatarHash, avatarLook, distinctSeeds, illustrationSource, lookDistance } from "./identity-avatar";

it("generates stable distinct human and robot avatars without network requests", () => {
  const human = renderToStaticMarkup(<IdentityAvatar id="1" name="User" kind="user" />);
  expect(renderToStaticMarkup(<IdentityAvatar id="1" name="User" kind="user" />)).toBe(human);
  expect(renderToStaticMarkup(<IdentityAvatar id="1" name="Agent" kind="agent" />)).not.toBe(human);
  expect(renderToStaticMarkup(<IdentityAvatar id="2" name="User" kind="user" />)).not.toBe(human);
  expect(human).toContain("data:image/svg+xml");
  expect(human).not.toContain('src="https:');
  expect(avatarHash("user:1")).toBe(avatarHash("user:1"));
});
it("renders distinct offline illustration families and stable seed variations", () => {
  const styles = ["portrait", "adventurer", "notionists", "lorelei", "pixel-art"] as const;
  const sources = styles.map(style => illustrationSource(style, "same-seed"));
  expect(new Set(sources).size).toBe(styles.length);
  for (const [index, style] of styles.entries()) {
    expect(illustrationSource(style, "same-seed")).toBe(sources[index]);
    expect(illustrationSource(style, "another-seed")).not.toBe(sources[index]);
    const svg = decodeURIComponent(sources[index]!.split(",").slice(1).join(","));
    expect(svg).toContain("<svg");
    expect(svg).not.toMatch(/<script|<foreignObject|<image\b/);
  }
  const robot = renderToStaticMarkup(<IdentityAvatar id="1" name="Robot" kind="agent" value={{style:"pixel"}} />);
  expect(robot).toContain('shape-rendering="crispEdges"');
});
it("renders emoji as text and never executable markup", () => {
  expect(renderToStaticMarkup(<IdentityAvatar id="1" name="User" kind="user" value={{ style: "emoji", emoji: "<script>" }} />)).toContain("&lt;script&gt;");
});

it("uses initials for spaces and offers workspace avatar styles without person controls", async () => {
  expect(renderToStaticMarkup(<IdentityAvatar id="space" name="Team" kind="workspace" />)).toContain("TE");
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  const host = document.createElement("div"); document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => root.render(<AvatarEditor id="space" name="Team" kind="workspace" onChange={() => {}} />));
    // Image selection uses the existing upload control, alongside initials/emoji.
    expect(host.querySelectorAll('button[aria-pressed]')).toHaveLength(2);
    expect(host.querySelector('select')).toBeNull();
    expect(host.querySelector('input[type="file"]')).not.toBeNull();
  } finally { await act(async () => root.unmount()); host.remove(); }
});
it("rejects an unsupported upload without changing the saved avatar", async () => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  const host = document.createElement("div"); document.body.append(host);
  const root = createRoot(host); const change = vi.fn();
  try {
    await act(async () => root.render(<AvatarEditor id="1" name="User" kind="user" onChange={change} />));
    const input = host.querySelector("input")!;
    Object.defineProperty(input, "files", { value: [new File(["<svg/>"], "a.svg", { type: "image/svg+xml" })] });
    await act(async () => input.dispatchEvent(new Event("change", { bubbles: true })));
    expect(host.querySelector('[role="alert"]')).not.toBeNull();
    expect(change).not.toHaveBeenCalled();
  } finally { await act(async () => root.unmount()); host.remove(); }
});

it("keeps offering clearly different looks, even where a style has few haircuts", () => {
  let n = 0;
  for (const [style, gender, prefix] of [["portrait", "female", ""], ["portrait", "male", ""], ["portrait", "female", SEED_VERSION], ["lorelei", "neutral", ""], ["notionists", "male", ""], ["pixel", "neutral", ""], ["pixel", "neutral", SEED_VERSION]] as const) {
    const seed = () => `${prefix}seed-${n++}`;
    const shown: ReturnType<typeof avatarLook>[] = [];
    // Ten batches in a row: no repeats, and the first batches are far apart.
    for (let batch = 0; batch < 10; batch++) {
      const picked = distinctSeeds({ kind: "user", id: "1", style, gender, count: 8, avoid: shown, seed });
      expect(picked).toHaveLength(8);
      for (const item of picked) expect(avatarLook("user", "1", { style, gender, seed: item.seed })).toEqual(item.look);
      if (batch === 0) for (const [i, a] of picked.entries()) for (const b of picked.slice(i + 1)) expect(lookDistance(style, a.look, b.look)).toBeGreaterThanOrEqual(3);
      shown.push(...picked.map(item => item.look));
    }
    if (style !== "pixel") for (const [i, a] of shown.entries()) for (const b of shown.slice(i + 1)) expect(lookDistance(style, a, b)).toBeGreaterThan(0);
  }
});

it("offers a batch of candidates, picks one, and shuffles to new ones", async () => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  const host = document.createElement("div"); document.body.append(host);
  const root = createRoot(host); const change = vi.fn();
  try {
    await act(async () => root.render(<AvatarEditor id="1" name="User" kind="user" value={{ style: "portrait", gender: "neutral", seed: "start" }} onChange={change} />));
    const seeds = () => [...host.querySelectorAll<HTMLButtonElement>("[data-avatar-candidate]")];
    expect(seeds()).toHaveLength(8);
    const first = seeds().map(button => button.innerHTML);
    await act(async () => seeds()[2]!.click());
    expect(change).toHaveBeenLastCalledWith(expect.objectContaining({ style: "portrait", gender: "neutral", seed: expect.any(String) }));
    await act(async () => host.querySelector<HTMLButtonElement>("[data-avatar-shuffle]")!.click());
    const second = seeds().map(button => button.innerHTML);
    expect(second).toHaveLength(8);
    expect(second.filter(html => first.includes(html))).toHaveLength(0);
  } finally { await act(async () => root.unmount()); host.remove(); }
});

it("draws new seeds from wider palettes and robot parts while old seeds keep their look", () => {
  const [fresh] = distinctSeeds({ kind: "user", id: "1", style: "portrait", gender: "neutral", count: 1 });
  expect(fresh!.seed.startsWith(SEED_VERSION)).toBe(true);
  // New flat portraits: natural skin, no near-white candy hair, no bald heads unless masculine.
  const skins = new Set<string>(), hair = new Set<string>();
  for (let i = 0; i < 200; i++) {
    const look = avatarLook("user", "1", { style: "portrait", gender: "neutral", seed: `${SEED_VERSION}${i}` });
    skins.add(String(look.baseColor)); hair.add(String(look.hair));
  }
  expect(skins.size).toBeGreaterThanOrEqual(6);
  expect(hair.has("mrClean")).toBe(false);
  // New robots vary in head, eyes, mouth and antenna, not only colour.
  const robots = new Set<string>();
  for (let i = 0; i < 300; i++) { const look = avatarLook("agent", "1", { style: "pixel", gender: "neutral", seed: `${SEED_VERSION}${i}` }); robots.add(`${look.head}${look.eyes}${look.mouth}${look.antenna}`); }
  expect(robots.size).toBeGreaterThan(150);
  const robot = renderToStaticMarkup(<IdentityAvatar id="1" name="Bot" kind="agent" value={{ style: "pixel", gender: "neutral", seed: `${SEED_VERSION}7` }} />);
  expect(robot).toContain('shape-rendering="crispEdges"');
});
