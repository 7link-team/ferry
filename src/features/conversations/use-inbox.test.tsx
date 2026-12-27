import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { api, ApiError } from "../../shared/api/api";
import { listAllWorkItems } from "../collaboration/api";
import { useWaiting } from "../collaboration/use-waiting";
import type { WorkItem } from "../collaboration/types";
import { toast } from "sonner";
import { useInbox } from "./use-inbox";
import { InboxBadge } from "./InboxBadge";
import { conversationText } from "./resource-config";

vi.mock("../../shared/api/api", async original => ({
  ...await original<typeof import("../../shared/api/api")>(), api: vi.fn(),
}));
vi.mock("sonner", () => ({ toast: vi.fn() }));
vi.mock("../collaboration/api", async original => ({
  ...await original<typeof import("../collaboration/api")>(), listAllWorkItems: vi.fn(),
}));

let root: Root, host: HTMLDivElement;
const open = vi.fn();
const permissions = new Set(["conversations.read", "collaboration.read"]);
const items = ["approval", "question", "ended_approval", "action_card", "reminder"].map((kind, i) => ({
  kind, conversation_id: "42", conversation_title: "Room", turn_id: "87",
  request_id: String(i), actions: [], tool: "edit", title: kind, card_id: "19", reminder_id: "23",
}));
function Shell({ ws = "1", grants = permissions }) {
  const inbox = useInbox(ws, "7", grants);
  return <>{["nav", "list"].map(key => <InboxBadge key={key} inbox={inbox} open={open} />)}</>;
}
beforeEach(() => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  vi.clearAllMocks();
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
});
afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  vi.useRealTimers();
});
const badges = () => [...host.querySelectorAll("[data-inbox-badge]")].map(el => el.textContent);

it("shares a single request and opens every item, including read-only items in the same room", async () => {
  vi.mocked(api).mockResolvedValue({ items, running: [{}], failed: [{}], truncated: false });
  await act(async () => root.render(<Shell grants={new Set(["conversations.read"])} />));
  expect(badges()).toEqual(["5", "5"]);
  expect(host.querySelector("button")?.ariaLabel).toContain(conversationText("personalInbox"));
  expect(host.querySelector("[data-waiting-badge]")).toBeNull();
  expect(vi.mocked(api).mock.calls[0]?.[0]).toBe("/workspaces/1/inbox");
  for (let i = 0; i < items.length; i++) {
    await act(async () => host.querySelector<HTMLElement>("[data-inbox-badge]")!.click());
    const rows = document.querySelectorAll<HTMLButtonElement>("[data-inbox-item]");
    expect(rows).toHaveLength(5);
    await act(async () => rows[i]!.click());
    expect(open).toHaveBeenLastCalledWith(items[i]);
  }
  expect(api).toHaveBeenCalledTimes(1);
  expect(listAllWorkItems).not.toHaveBeenCalled();
});

it("uses the server truncation flag and removes stale counts on a forbidden refresh", async () => {
  vi.useFakeTimers();
  vi.mocked(api).mockResolvedValueOnce({ items: Array(100).fill(items[0]), truncated: true })
    .mockRejectedValueOnce(new ApiError("denied", 403));
  await act(async () => root.render(<Shell />));
  expect(badges()).toEqual(["100+", "100+"]);
  await act(async () => vi.advanceTimersByTimeAsync(59_999).then(() => {}));
  expect(api).toHaveBeenCalledTimes(1);
  await act(async () => vi.advanceTimersByTimeAsync(1).then(() => {}));
  expect(api).toHaveBeenCalledTimes(2);
  expect(badges()).toEqual([]);
  expect(listAllWorkItems).not.toHaveBeenCalled();
});

it("keeps human work counts and arrival toasts independent on a current server", async () => {
  vi.useFakeTimers();
  vi.mocked(api).mockResolvedValue({ items, truncated: false });
  const mine = { id: "a", assignee_kind: "user", assignee_id: "7", attention: "human", status: "in_progress", title: "Review", number: 1 } as WorkItem;
  vi.mocked(listAllWorkItems).mockResolvedValueOnce([]).mockResolvedValue([mine, { ...mine, assignee_id: "8" }]);
  function Both() {
    const work = useWaiting("1", "7", permissions, open);
    return <><output>{work}</output><Shell /></>;
  }
  await act(async () => root.render(<Both />));
  expect(host.querySelector("output")?.textContent).toBe("0");
  expect(toast).not.toHaveBeenCalled();
  await act(async () => { await vi.advanceTimersByTimeAsync(60_000); });
  expect(host.querySelector("output")?.textContent).toBe("1");
  expect(toast).toHaveBeenCalledTimes(1);
  expect(badges()).toEqual(["5", "5"]);
  expect(api).toHaveBeenCalledTimes(2);
  expect(listAllWorkItems).toHaveBeenCalledTimes(2);
});

it("drops the inbox when conversation access is revoked", async () => {
  vi.mocked(api).mockResolvedValue({ items });
  await act(async () => root.render(<Shell />));
  expect(badges()).toEqual(["5", "5"]);
  await act(async () => root.render(<Shell grants={new Set(["collaboration.read"])} />));
  expect(badges()).toEqual([]);
  expect(api).toHaveBeenCalledTimes(1);
  expect(listAllWorkItems).not.toHaveBeenCalled();
});

it("hides a missing inbox without falling back to work items", async () => {
  vi.mocked(api).mockRejectedValueOnce(new ApiError("missing", 404));
  await act(async () => root.render(<Shell />));
  expect(badges()).toEqual([]);
  expect(listAllWorkItems).not.toHaveBeenCalled();
});

it("ignores late responses after switching workspaces", async () => {
  let finish!: (data: unknown) => void;
  vi.mocked(api).mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }))
    .mockResolvedValueOnce({ items: [], running: [{}], failed: [{}] });
  await act(async () => root.render(<Shell />));
  await act(async () => root.render(<Shell ws="2" />));
  await act(async () => finish({ items }));
  expect(badges()).toEqual([]);
  expect(listAllWorkItems).not.toHaveBeenCalled();
});
