import { describe, expect, it, vi } from "vitest";
import * as api from "../../shared/api/api";
import { composerQueueAction, mergeBlock, moveQueueItem, resumeQueue, sendWithQueueFallback, type QueueItem } from "./conversation-queue";

const key = { ctrlKey: false, metaKey: false, altKey: false };
const item = (id: string, patch: Partial<QueueItem> = {}): QueueItem => ({
  id, client_id: id, prompt: id, attachments: [], reply_to: "0", state: "queued",
  position: 1, version: 1, editing: false, approval_mode: "assisted", options_changed: false,
  reason: "", ...patch,
});

describe("private server queue", () => {
  it("swaps the running-turn actions without changing idle shortcuts", () => {
    expect(composerQueueAction("enter", "queue", true, key)).toBe("queue");
    expect(composerQueueAction("enter", "queue", true, { ...key, metaKey: true })).toBe("steer");
    expect(composerQueueAction("ctrl-enter", "steer", true, { ...key, ctrlKey: true })).toBe("steer");
    expect(composerQueueAction("ctrl-enter", "steer", true, { ...key, ctrlKey: true, altKey: true })).toBe("queue");
    expect(composerQueueAction("ctrl-enter", "steer", true, key)).toBeUndefined();
    expect(composerQueueAction("enter", "queue", false, { ...key, ctrlKey: true })).toBeUndefined();
  });

  it("keeps the original order available for the server compare-and-swap", () => {
    const was = ["a", "b", "c"];
    expect(moveQueueItem(was, "b", 0)).toEqual(["b", "a", "c"]);
    expect(moveQueueItem(was, "a", 2)).toEqual(["b", "c", "a"]);
    expect(was).toEqual(["a", "b", "c"]);
  });

  it("blocks merging changed options and uncertain delivery", () => {
    expect(mergeBlock([item("a"), item("b", { options_changed: true })])).toBe("queueOptionsChanged");
    expect(mergeBlock([item("a"), item("b", { reason: "unconfirmed" })])).toBe("queueUnconfirmed");
    expect(mergeBlock([item("a"), item("b", { editing: true })])).toBe("queueMergeEditing");
    expect(mergeBlock([item("a"), item("b", { reply_to: "42" })])).toBe("queueMergeReply");
    expect(mergeBlock([item("a"), item("b")])).toBeUndefined();
  });

  it("re-reads a stale resume and only suppresses the conflict if the queue resumed", async () => {
    const conflict = new api.ApiError("stale", 409);
    const post = vi.fn().mockRejectedValue(conflict);
    const view = { items: [], enabled: true, limit: 20, paused: false, reason: null, pause_version: 8 };
    const read = vi.fn().mockResolvedValue(view);
    await expect(resumeQueue(post, read, 7, "a")).resolves.toEqual(view);
    expect(post).toHaveBeenCalledWith("/resume", "POST", { id: "a", pause_version: 7 });
    read.mockResolvedValue({ ...view, paused: true });
    await expect(resumeQueue(post, read, 7)).rejects.toBe(conflict);
    expect(read).toHaveBeenCalledTimes(2);
  });
  it("queues the identical direct-send body only after a classified busy response", async () => {
    const fetch = vi.spyOn(api, "localizedFetch");
    const write = vi.fn();
    const body = { client_id: "same-message", prompt: "Keep my identity", attachments: [], reply_to: "21" };
    try {
      fetch.mockResolvedValueOnce(new Response(JSON.stringify({ error: "Busy" }), {
        status: 409, headers: { "x-error-code": "conversation_busy" },
      }));
      await sendWithQueueFallback("/conversation", write, body);
      expect(fetch).toHaveBeenCalledWith("/api/conversation/turns", expect.objectContaining({
        body: JSON.stringify(body), method: "POST",
      }));
      expect(write).toHaveBeenCalledExactlyOnceWith("", "POST", body);
      fetch.mockResolvedValueOnce(new Response(JSON.stringify({ error: "Review this conflict." }), { status: 409 }));
      await expect(sendWithQueueFallback("/conversation", write, body)).rejects.toThrow("Review this conflict.");
      expect(write).toHaveBeenCalledOnce();
    } finally {
      fetch.mockRestore();
    }
  });

});
