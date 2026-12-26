import { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import { ConversationMembers, memberWorkState } from "./ConversationMembers";
import { conversationText as t } from "./resource-config";
import * as apiModule from "../../shared/api/api";

it("continues removal only for an authorized member and never guesses a missing version", async () => {
  Object.assign(globalThis,{IS_REACT_ACT_ENVIRONMENT:true});
  const host=document.createElement("div"); document.body.append(host);
  const root=createRoot(host);
  const remove=vi.fn(async()=>{});
  const render=(canRemove:boolean)=>act(async()=>root.render(<ConversationMembers open onOpenChange={vi.fn()} selected="agent:91"
    onSelect={vi.fn()} title="Room" members={[{id:"91",name:"Helper",kind:"agent",removing:true,canRemove}]}
    turns={[]} connected ownerId="1" viewerId="2" primaryAgentId="7" workspace="2" permissions={new Set(["conversations.run"])}
    onRemoveAgent={remove} onCancelRemoval={vi.fn()} manage={null} executionDetails={null}/>));
  try {
    await render(false);
    expect(document.body.textContent).toContain(t("conversationExecution.removalPending"));
    expect(document.querySelector("[data-continue-removal],[data-cancel-removal]")).toBeNull();
    await render(true);
    expect(document.querySelector("[data-cancel-removal]")).toBeNull();
    await act(async()=>document.querySelector<HTMLButtonElement>("[data-continue-removal]")!.click());
    expect(remove).toHaveBeenCalledWith("91");
  } finally {await act(async()=>root.unmount()); host.remove();}
});

it("shows a protected instance without blocking explicit member removal", async () => {
  Object.assign(globalThis,{IS_REACT_ACT_ENVIRONMENT:true});
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  const remove = vi.fn(async () => {});
  try {
    await act(async () => root.render(<ConversationMembers open onOpenChange={vi.fn()} selected="agent:91" onSelect={vi.fn()}
      title="Room" members={[{id:"91",name:"Helper",kind:"agent",canRemove:true,worktreeStatus:"recycled"}]}
      turns={[]} connected ownerId="1" viewerId="1" primaryAgentId="7" workspace="2" permissions={new Set(["conversations.run"])}
      onRemoveAgent={remove} manage={null} executionDetails={null}/>));
    const dialog = document.querySelector('[role="dialog"]')!;
    expect(dialog.textContent).toContain(t("conversationExecution.recycled"));
    expect(dialog.textContent).toContain(t("conversationExecution.protected"));
    await act(async () => [...dialog.querySelectorAll("button")].find(b=>b.textContent===t("removeAgent"))!.click());
    expect(remove).toHaveBeenCalledWith("91");
  } finally { await act(async () => root.unmount()); host.remove(); }
});

it("distinguishes live work, approval, idle after failure and lost connection", () => {
  const turn = { id: "1", state: "running", decisions: {} };
  expect(memberWorkState([turn], true)).toBe("running");
  expect(memberWorkState([{ ...turn, state: "queued" }], true)).toBe("queued");
  expect(memberWorkState([{ ...turn, decisions: { a: { decision: null, sent: false } } }], true)).toBe("statusApproval");
  expect(memberWorkState([{ ...turn, state: "stopping" }], true)).toBe("stopping");
  expect(memberWorkState([{ ...turn, state: "failed" }], true)).toBe("statusIdle");
  expect(memberWorkState([turn], false)).toBe("statusUnknown");
});
it("gates direct chat and surfaces failure before opening a new conversation", async () => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  const host = document.createElement("div"); document.body.append(host); const root = createRoot(host);
  const open = vi.fn(); const request = vi.spyOn(apiModule, "api").mockRejectedValue(Error("Permission changed"));
  const props = { open: true, onOpenChange: vi.fn(), selected: "agent:7", onSelect: vi.fn(), title: "Room", members: [{ id: "7", name: "Helper", kind: "agent" as const }], turns: [], connected: true, ownerId: "1", viewerId: "1", primaryAgentId: "7", workspace: "2", onOpenConversation: open, manage: null, executionDetails: null };
  try {
    await act(async () => root.render(<ConversationMembers {...props} permissions={new Set()} />));
    expect([...document.querySelectorAll("button")].some(button => button.textContent?.includes(t("startDirectChat")))).toBe(false);
    await act(async () => root.render(<ConversationMembers {...props} permissions={new Set(["conversations.create", "ai-agents.read", "ai-agents.use"])} />));
    const button = [...document.querySelectorAll("button")].find(button => button.textContent?.includes(t("startDirectChat")))!;
    await act(async () => button.click());
    expect(document.querySelector('[role="alert"]')?.textContent).toBe("Permission changed");
    expect(open).not.toHaveBeenCalled();
    request.mockResolvedValue({ id: "20" });
    await act(async () => button.click());
    expect(open).toHaveBeenCalledWith("20");
    expect(request).toHaveBeenLastCalledWith("/workspaces/2/conversations", expect.objectContaining({ body: JSON.stringify({ agent_id: "7", title: "Helper" }) }));
  } finally { await act(async () => root.unmount()); host.remove(); request.mockRestore(); }
});
