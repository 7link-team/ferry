import { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import * as api from "../../shared/api/api";
import { clearSession, observeSessionIdentity } from "../../shared/api/session";
import { draftKey, emptyDraft, readDraft } from "./draft-storage";
import { useConversationDraft, type DraftSend } from "./use-draft";

const endpoint = "/workspaces/4/conversations/1";
const key = draftKey("2", "4", "1");
const body = (prompt: string) => ({ prompt, attachments: [] });
function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>(done => { resolve = done; });
  return { promise, resolve };
}
let root: Root;
let container: HTMLDivElement;
let sync: ReturnType<typeof useConversationDraft>;
const drafts = new Map();

function Probe() {
  sync = useConversationDraft(key, endpoint, drafts, "1");
  return <span>{sync.body.prompt}</span>;
}
const mount = async () => act(async () => root.render(<Probe />));

beforeEach(() => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  clearSession();
  drafts.clear();
  container = document.body.appendChild(document.createElement("div"));
  root = createRoot(container);
});
afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
  vi.restoreAllMocks();
});

it.each(["signout", "401", "identity", "other tab"])("revokes an already left draft after %s", async reason => {
  observeSessionIdentity("2");
  const request = vi.spyOn(api, "api").mockResolvedValue({ version: 4, body: body("account A") });
  await mount();
  const abandoned = sync;
  let send!: DraftSend;
  await act(async () => { send = await abandoned.begin(); });
  await act(async () => root.render(null));
  if (reason === "identity") observeSessionIdentity("3");
  else if (reason === "401") window.dispatchEvent(new Event("ferry:unauthorized"));
  else if (reason === "other tab") window.dispatchEvent(new StorageEvent("storage", { key: "conversation-draft-logout/2" }));
  else clearSession();
  request.mockClear();
  send.finish(false);
  await abandoned.refresh();
  await abandoned.flush();
  expect(send.signal?.aborted).toBe(true);
  expect(abandoned.body).toBe(emptyDraft);
  expect(readDraft(key)).toBeUndefined();
  expect(request).not.toHaveBeenCalled();
});

it("freezes the version before an in-flight read can return another device's draft", async () => {
  const other = deferred<{ version: number; body: ReturnType<typeof body> }>();
  const request = vi.spyOn(api, "api").mockResolvedValueOnce({ version: 2, body: body("ours") })
    .mockImplementationOnce(() => other.promise as never);
  await mount();
  await act(async () => { void sync.refresh(); });
  let sending!: Promise<DraftSend>;
  await act(async () => { sending = sync.begin(); });
  await act(async () => other.resolve({ version: 3, body: body("theirs") }));
  const sent = await sending;
  expect(sent.version).toBe(2);
  expect(container.textContent).toBe("");
  expect(request).toHaveBeenCalledTimes(2);
});

it("lets an already-started save of exactly the sent draft advance its version", async () => {
  const saved = deferred<{ version: number }>();
  vi.spyOn(api, "api").mockResolvedValueOnce({ version: 2, body: body("old") })
    .mockImplementationOnce(() => saved.promise as never);
  await mount();
  await act(async () => { sync.edit(body("new")); void sync.flush(); });
  let sending!: Promise<DraftSend>;
  await act(async () => { sending = sync.begin(); });
  await act(async () => saved.resolve({ version: 3 }));
  expect((await sending).version).toBe(3);
});

it("keeps later typing separate until the same client ID has a receipt", async () => {
  let accepted = false;
  const request = vi.spyOn(api, "api").mockImplementation(async (path, init) => {
    if (path.endsWith("/send-receipts/original")) {
      if (!accepted) throw new api.ApiError("offline", 0);
      return { id: "19", client_id: "original" } as never;
    }
    if (init?.method === "PUT") return { version: 8 } as never;
    return { version: accepted ? 7 : 6, body: accepted ? emptyDraft : body("sent") } as never;
  });
  await mount();
  let sent!: DraftSend;
  await act(async () => { sent = await sync.begin(false, "original"); sync.edit(body("next")); });
  expect(readDraft(key)?.uncertain).toBe("original");
  await act(async () => {
    expect(await sent.unknown?.("original")).toBe(false);
    sent.finish(false, null, false);
    await sync.refresh();
    await sync.flush();
  });
  expect(container.textContent).toBe("next");
  expect(request.mock.calls.some(([, init]) => init?.method === "PUT")).toBe(false);
  accepted = true;
  await act(async () => { await sync.refresh(); await sync.flush(); });
  const put = request.mock.calls.find(([, init]) => init?.method === "PUT")?.[1];
  expect(JSON.parse(String(put?.body))).toMatchObject({ version: 7, body: { prompt: "next" } });
  expect(request.mock.calls.filter(([path]) => path.endsWith("/send-receipts/original"))).toHaveLength(3);
});

it("returns a message that never arrived, also after a reload, and repeats it under its first client ID", async () => {
  let online = false;
  vi.spyOn(api, "api").mockImplementation(async (path, init) => {
    if (!online) throw new api.ApiError("offline", 0);
    if (path.includes("/send-receipts/")) return { id: null, client_id: "original" } as never;
    if (init?.method === "PUT") return { version: 7 } as never;
    return { version: 6, body: emptyDraft } as never;
  });
  await mount();
  await act(async () => sync.edit(body("sent")));
  await act(async () => {
    const send = await sync.begin(false, "original");
    sync.edit(body("next"));
    expect(await send.unknown?.("original")).toBe(false);
    send.finish(false, null, false);
  });
  expect(sync.body.prompt).toBe("next");
  await act(async () => root.render(null));
  online = true;
  await mount();
  await act(async () => { await sync.refresh(); });
  expect(sync.awaitingReceipt).toBe(false);
  expect(sync.body.prompt).toBe("sent\nnext");
  await act(async () => sync.edit(body("sent")));
  expect(sync.clientFor(sync.body)).toBe("original");
  expect(sync.clientFor(body("other"))).toBeUndefined();
});

it("keeps an unsaved draft while an expired access token is renewed", async () => {
  vi.spyOn(api, "api").mockRejectedValue(new api.ApiError("expired", 401));
  await mount();
  await act(async () => { sync.edit(body("half a thought")); await sync.flush(); });
  expect(sync.body.prompt).toBe("half a thought");
  expect(readDraft(key)?.body.prompt).toBe("half a thought");
});

it("clears a legacy send with the frozen version before saving later typing", async () => {
  const request = vi.spyOn(api, "api").mockResolvedValueOnce({ version: 5, body: body("sent") })
    .mockResolvedValueOnce({ version: 6 }).mockResolvedValueOnce({ version: 7 });
  await mount();
  await act(async () => {
    const sent = await sync.begin();
    sync.edit(body("next"));
    sent.finish(true, undefined, true, true);
    await sync.flush();
  });
  expect(request.mock.calls.slice(1).map(([, options]) => JSON.parse(String(options?.body))))
    .toMatchObject([{ version: 5, body: { prompt: "" } }, { version: 6, body: { prompt: "next" } }]);
});
