import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { commonText, i18n } from "../i18n/i18n";
import { actionPlaces, placeFor } from "../resources/standard-actions";
import type { RowAction } from "../resources/types";
import { RowActions, useRowActionsWidth, type RowActionItem } from "./row-actions";

let root: Root, host: HTMLDivElement;
beforeEach(async () => {
  await i18n.changeLanguage("en-US");
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  vi.stubGlobal("ResizeObserver", class { observe() {} unobserve() {} disconnect() {} });
  Element.prototype.scrollIntoView ??= () => {};
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.unstubAllGlobals(); });

const items = (count: number, patch: (index: number) => Partial<RowActionItem> = () => ({})): RowActionItem[] =>
  Array.from({ length: count }, (_, index) => ({ key: `a${index}`, label: `Action ${index}`, icon: <i />, ...patch(index) }));
const render = (value: RowActionItem[]) => act(async () => root.render(<RowActions items={value} />));
const inline = () => [...host.querySelectorAll("[data-row-action]")];
const more = () => host.querySelector<HTMLButtonElement>("[data-row-actions-more]");
const open = () => act(async () => { more()!.focus(); more()!.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true })); });
const menu = () => [...document.querySelectorAll<HTMLElement>('[role="menuitem"]')];

it.each([[1, 1, false], [3, 3, false], [4, 4, false], [5, 3, true], [10, 3, true]])("shows %i actions as %i icons, more menu: %s", async (count, icons, hasMenu) => {
  await render(items(count));
  expect(inline()).toHaveLength(icons);
  expect(!!more()).toBe(hasMenu);
  if (!hasMenu) return;
  await open();
  expect(menu().map(node => node.textContent)).toEqual(Array.from({ length: count - icons }, (_, i) => `Action ${i + icons}`));
});

it.each([
  ["mouse", "", [80, 132, 168, 168]],
  ["touch tablet", "(pointer: coarse)", [80, 156, 200, 200]],
  ["phone", "(max-width: 767px)", [80, 80, 80, 80]],
])("makes the column as wide as the icons it shows: %s", async (_device, matching, widths) => {
  vi.stubGlobal("matchMedia", (query: string) => ({ matches: query === matching, addEventListener() {}, removeEventListener() {} }));
  const Width = ({ total }: { total: number }) => <i>{useRowActionsWidth(total)} </i>;
  await act(async () => root.render(<>{[1, 3, 4, 9].map(total => <Width key={total} total={total} />)}</>));
  expect(host.textContent!.trim().split(" ").map(Number)).toEqual(widths);
});

it("keeps an unavailable action in place with its reason and does not run it, inline and in the menu", async () => {
  const run = vi.fn();
  await render(items(6, index => ({ onSelect: run, ...(index === 1 || index === 4 ? { unavailable: "Already done" } : {}) })));
  const greyed = inline()[1] as HTMLButtonElement;
  expect(greyed.getAttribute("aria-disabled")).toBe("true");
  expect(greyed.title).toBe("Action 1：Already done");
  await act(async () => greyed.click());
  await open();
  const item = menu()[1]!;
  expect(item.getAttribute("aria-disabled")).toBe("true");
  expect(item.textContent).toBe("Action 4Already done");
  await act(async () => item.click());
  expect(run).not.toHaveBeenCalled();
  expect(menu()).toHaveLength(3);
  await act(async () => menu()[0]!.click());
  expect(run).toHaveBeenCalledTimes(1);
  expect(menu()).toHaveLength(0);
});

it("separates a final destructive action and keeps links real inside the menu", async () => {
  const go = vi.fn();
  await render(items(6, index => index === 5 ? { destructive: true } : index === 4 ? { href: "/tab", newTab: true } : index === 3 ? { href: "/page", onSelect: go } : {}));
  await open();
  const [page, tab, remove] = menu();
  expect(tab!.getAttribute("target")).toBe("_blank");
  expect(tab!.getAttribute("rel")).toContain("noopener");
  expect(remove!.dataset.variant).toBe("destructive");
  expect(document.querySelectorAll('[role="separator"]')).toHaveLength(1);
  await act(async () => page!.click());
  expect(go).toHaveBeenCalledTimes(1);
  expect(menu()).toHaveLength(0);
});

it("puts every action behind one button on a phone", async () => {
  vi.stubGlobal("matchMedia", () => ({ matches: true, addEventListener() {}, removeEventListener() {} }));
  await render(items(2));
  expect(inline()).toHaveLength(0);
  expect(more()!.getAttribute("aria-label")).toBe(commonText("table.actions"));
  await open();
  expect(menu()).toHaveLength(2);
});

it("exposes a toggle's state and keeps its action available from the phone menu", async () => {
  const run = vi.fn();
  await render(items(1, () => ({ pressed: true, onSelect: run })));
  expect(inline()[0]?.getAttribute("aria-pressed")).toBe("true");

  vi.stubGlobal("matchMedia", () => ({ matches: true, addEventListener() {}, removeEventListener() {} }));
  await render(items(1, () => ({ pressed: false, onSelect: run })));
  await open();
  const toggle = document.querySelector<HTMLElement>('[role="menuitemcheckbox"]')!;
  expect(toggle.getAttribute("aria-checked")).toBe("false");
  await act(async () => toggle.click());
  expect(run).toHaveBeenCalledOnce();
});

it("announces a running menu action and a locked toggle as disabled", async () => {
  await render(items(5, index => index === 3 ? { pressed: true, disabled: true } : { busy: index === 4 }));
  expect(more()!.getAttribute("aria-busy")).toBe("true");
  await open();
  expect(menu()[0]?.getAttribute("aria-disabled")).toBe("true");
  expect(document.querySelector('[role="menuitemcheckbox"]')?.getAttribute("aria-disabled")).toBe("true");
});

it("orders places by list, delete last, with opposites sharing one place", () => {
  type Row = { on: boolean };
  const actions: RowAction<Row>[] = [
    { kind: "delete", label: "Delete", destructive: true },
    { label: "Pause", slot: "run", when: row => row.on }, { label: "Resume", slot: "run", when: row => !row.on },
    { kind: "clone", label: "Clone" }, { label: "Sync", disabled: row => row.on, disabledReason: () => "Running" }, { kind: "view", label: "View" }, { kind: "edit", label: "Edit" },
  ];
  const row = (on: boolean) => actionPlaces(actions).map(choices => { const place = placeFor(choices, { on }); return place.unavailable ? `${place.action.label}: ${place.unavailable}` : place.action.label; });
  expect(row(true)).toEqual(["View", "Edit", "Clone", "Pause", "Sync: Running", "Delete"]);
  expect(row(false)).toEqual(["View", "Edit", "Clone", "Resume", "Sync", "Delete"]);
});
