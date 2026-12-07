import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import * as resource from "../../shared/api/resource";
import { AgentRoster, KindChoice, PeoplePicker } from "./RosterFields";

let root: Root;
let host: HTMLDivElement;
beforeEach(() => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  host = document.createElement("div"); document.body.append(host); root = createRoot(host);
  vi.spyOn(resource, "listResource").mockImplementation(async (_workspace, name) => ({
    items: name === "ai-agents"
      ? [{ id: "a1", name: "Builder", runtime: "claude", model: "opus" }, { id: "a2", name: "Reviewer", runtime: "codex" }]
      : [{ id: "u1", name: "Ann" }, { id: "u2", name: "Bo" }],
    total: 2, page: 1, page_size: 200,
  }) as never);
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); vi.restoreAllMocks(); });

it("offers the two conversation types as one choice", async () => {
  const onChange = vi.fn();
  await act(async () => root.render(<KindChoice value="private" onChange={onChange} />));
  const radios = [...host.querySelectorAll<HTMLButtonElement>("[role=radio]")];
  expect(radios.map(r => r.getAttribute("aria-checked"))).toEqual(["true", "false"]);
  await act(async () => radios[1]!.click());
  expect(onChange).toHaveBeenCalledWith("group");
});

it("lists Agents in place and lets each selected one set its own approval mode", async () => {
  const onChange = vi.fn();
  await act(async () => root.render(<AgentRoster workspace="1" value={["a1"]} modes={{}} canSetModes onChange={onChange} />));
  expect(host.querySelector("[data-roster=agent]")!.textContent).toContain("claude · opus");
  // Only the selected Agent shows its approval setting, defaulting to the room's.
  const selects = host.querySelectorAll<HTMLSelectElement>("select");
  expect(selects).toHaveLength(1);
  expect(selects[0]!.value).toBe("");
  await act(async () => { selects[0]!.value = "assisted"; selects[0]!.dispatchEvent(new Event("change", { bubbles: true })); });
  expect(onChange).toHaveBeenLastCalledWith({ agent_ids: ["a1"], agent_modes: { a1: "assisted" } });
});

it("drops an Agent's own mode when it is removed", async () => {
  const onChange = vi.fn();
  await act(async () => root.render(<AgentRoster workspace="1" value={["a1", "a2"]} modes={{ a1: "yolo", a2: "request" }} canSetModes onChange={onChange} />));
  const boxes = host.querySelectorAll<HTMLInputElement>("input[type=checkbox]");
  await act(async () => boxes[0]!.click());
  expect(onChange).toHaveBeenLastCalledWith({ agent_ids: ["a2"], agent_modes: { a2: "request" } });
});

it("picks people by checking rows and filters by search", async () => {
  const onChange = vi.fn();
  await act(async () => root.render(<PeoplePicker workspace="1" value={[]} onChange={onChange} />));
  const search = host.querySelector<HTMLInputElement>("input[type=search]")!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(search, "bo");
    search.dispatchEvent(new Event("input", { bubbles: true }));
  });
  const rows = host.querySelectorAll("[data-roster=user] li");
  expect(rows).toHaveLength(1);
  await act(async () => host.querySelector<HTMLInputElement>("input[type=checkbox]")!.click());
  expect(onChange).toHaveBeenCalledWith(["u2"]);
});
