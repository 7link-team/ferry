import { act, useState } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { Composer, type ComposerDraft } from "./Composer";
import {
  mentionAt,
  mentionRanges,
  selectMentionDeletion,
} from "./MentionSuggestions";
let host: HTMLDivElement, root: ReturnType<typeof createRoot>;
beforeEach(() => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  localStorage.clear();
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
});
afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  localStorage.clear();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it("recognizes a caret mention in the middle of a message, excluding emails and text selections", () => {
  expect(mentionAt("before @Al after", 10)).toEqual({
    start: 7,
    end: 10,
    query: "Al",
  });
  expect(mentionAt("x@example.com", 6)).toBeNull();
  expect(mentionAt("@Alice", 2, 5)).toBeNull();
  expect(mentionAt("@Alice done", 11)).toBeNull();
  expect(mentionAt("first\n@张", 8)?.query).toBe("张");
});

async function mountGroup(prompt = "", extra = 0, textOnly = false, sendDisabled = false) {
  vi.stubGlobal(
    "ResizeObserver",
    class {
      observe() {}
      disconnect() {}
    },
  );
  const send = vi.fn(async () => {}),
    drafts: ComposerDraft[] = [];
  function Test() {
    const [draft, setDraft] = useState<ComposerDraft>({
      prompt,
      attachments: [],
    });
    return (
      <Composer
        endpoint="/workspaces/1/conversations/2"
        draft={draft}
        onChange={(value) => {
          drafts.push(value);
          setDraft(value);
        }}
        onSend={send}
        disabled={false}
        busy={false}
        onStop={() => {}}
        group
        textOnly={textOnly}
        sendDisabled={sendDisabled}
        agents={[
          { id: "off", name: "Offline", state: "disabled" },
          { id: "ai", name: "Assistant", state: "active" },
        ]}
        people={[
          { id: "alice", name: "Alice" },
          { id: "alex", name: "Alex" },
          ...Array.from({ length: extra }, (_, i) => ({
            id: `p${i}`,
            name: `Person ${i}`,
          })),
        ]}
      />
    );
  }
  await act(async () => root.render(<Test />));
  return { input: host.querySelector("textarea")!, send, drafts };
}

it("keeps the text-only composer free from uploads, recording and mention targets", async () => {
  const request = vi.fn();
  vi.stubGlobal("fetch", request);
  const { input, send, drafts } = await mountGroup("", 0, true);
  expect(host.querySelector('input[type="file"]')).toBeNull();
  expect(host.querySelector("[data-composer-tools]")).toBeNull();
  const files = [new File(["fixture"], "fixture.txt")];
  const paste = new Event("paste", { bubbles: true, cancelable: true });
  Object.defineProperty(paste, "clipboardData", { value: { files } });
  const drop = new Event("drop", { bubbles: true, cancelable: true });
  Object.defineProperty(drop, "dataTransfer", { value: { files } });
  await act(async () => {
    input.dispatchEvent(paste);
    input.dispatchEvent(drop);
  });
  await write(input, "@Alice");
  expect(drafts.at(-1)).toEqual({ prompt: "@Alice", attachments: [] });
  expect(host.querySelector('[role="listbox"]')).toBeNull();
  await act(async () => input.closest("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
  expect(send).toHaveBeenCalledTimes(1);
  expect(request).not.toHaveBeenCalled();
});

it("keeps the text editable while the terminal forbids submission", async () => {
  const { input, send, drafts } = await mountGroup("draft", 0, true, true);
  expect(input.disabled).toBe(false);
  await write(input, "keep my text");
  expect(drafts.at(-1)?.prompt).toBe("keep my text");
  expect(host.querySelector<HTMLButtonElement>('button[type="submit"]')?.disabled).toBe(true);
  await key(input, "Enter");
  await act(async () => input.closest("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true })));
  expect(send).not.toHaveBeenCalled();
});
async function write(
  input: HTMLTextAreaElement,
  value: string,
  caret = value.length,
  inputType = "insertText",
) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(
      HTMLTextAreaElement.prototype,
      "value",
    )!.set!.call(input, value);
    input.setSelectionRange(caret, caret);
    input.dispatchEvent(new InputEvent("input", { bubbles: true, inputType }));
  });
}
async function key(
  input: HTMLTextAreaElement,
  name: string,
  composing = false,
) {
  await act(async () =>
    input.dispatchEvent(
      new KeyboardEvent("keydown", {
        key: name,
        bubbles: true,
        cancelable: true,
        isComposing: composing,
      }),
    ),
  );
}
it("starts mobile input at one row and grows content without changing the desktop resize preference", async () => {
  localStorage.setItem("ui.chat.composerHeight", "288");
  const { input, send } = await mountGroup("");
  expect(input.rows).toBe(1);
  expect(input.style.getPropertyValue("--mobile-composer-height")).toBe("44px");
  Object.defineProperty(input,"scrollHeight",{configurable:true,get:()=>132});
  await write(input,"Long draft\nsecond line");
  expect(input.style.getPropertyValue("--mobile-composer-height")).toBe("132px");
  await write(input,"");
  expect(input.style.getPropertyValue("--mobile-composer-height")).toBe("44px");
  expect(localStorage.getItem("ui.chat.composerHeight")).toBe("288");
  expect(send).not.toHaveBeenCalled();
});
it("filters at the caret, navigates and inserts a person without sending or losing following text", async () => {
  const { input, send, drafts } = await mountGroup();
  await write(input, "before @Al after", 10);
  expect(document.querySelectorAll('[role="option"]')).toHaveLength(2);
  await key(input, "ArrowDown");
  await key(input, "Enter");
  expect(input.value).toBe("before @Alex after");
  expect(drafts.at(-1)?.mentions).toEqual(["alex"]);
  expect(send).not.toHaveBeenCalled();
  expect(document.querySelector("[data-mention-popup]")).toBeNull();
});
it("Backspace selects the whole mention and its separator; deleting text clears the selected recipient", async () => {
  const { input, drafts } = await mountGroup();
  await write(input, "@Ass");
  await key(input, "Enter");
  input.setSelectionRange(input.value.length, input.value.length);
  await key(input, "Backspace");
  expect([input.selectionStart, input.selectionEnd]).toEqual([
    0,
    "@Assistant ".length,
  ]);
  await write(input, "", 0, "deleteContentBackward");
  expect(drafts.at(-1)?.targets).toEqual([]);
  expect(
    document.querySelector(
      '[data-conversation-composer] button[title="Assistant"]',
    ),
  ).toBeNull();
});
it("Delete inside a mention expands to its full name without deleting surrounding text", async () => {
  const { input, drafts } = await mountGroup();
  await write(input, "before @Ali after", 11);
  await key(input, "Enter");
  input.setSelectionRange(9, 9);
  await key(input, "Delete");
  expect([input.selectionStart, input.selectionEnd]).toEqual([7, 14]);
  await write(input, "before after", 7, "deleteContentForward");
  expect(drafts.at(-1)?.mentions).toEqual([]);
  expect(input.value).toBe("before after");
});
it("cutting one of repeated mentions keeps its target; removing the last clears it and undo/redo restores coherently", async () => {
  const { input, drafts } = await mountGroup();
  await write(input, "@Ass");
  await key(input, "Enter");
  await write(input, "@Assistant @Assistant ");
  await write(input, "@Assistant ", 11, "deleteByCut");
  expect(drafts.at(-1)?.targets).toEqual(["ai"]);
  await write(input, "", 0, "deleteByCut");
  expect(drafts.at(-1)?.targets).toEqual([]);
  await write(input, "@Assistant ", 11, "historyUndo");
  expect(drafts.at(-1)?.targets).toEqual(["ai"]);
  await write(input, "", 0, "historyRedo");
  expect(drafts.at(-1)?.targets).toEqual([]);
});
it("matches full names including spaces and expands partial selection; emails and name prefixes stay ordinary text", () => {
  const alice = { id: "1", name: "Alice", human: true, state: "active" },
    full = { ...alice, id: "2", name: "Alice Smith" };
  expect(
    mentionRanges("x@Alice @Alice Smith, @Alice!", [alice, full]).map(
      (r) => r.option.id,
    ),
  ).toEqual(["2", "1"]);
  const input = document.createElement("textarea");
  input.value = "before @Alice Smith after";
  input.setSelectionRange(10, 13);
  selectMentionDeletion(input, [full], true);
  expect([input.selectionStart, input.selectionEnd]).toEqual([7, 19]);
  input.value = "@AliceExtra ";
  input.setSelectionRange(5, 5);
  selectMentionDeletion(input, [alice], true);
  expect([input.selectionStart, input.selectionEnd]).toEqual([5, 5]);
});
it("keeps a bounded list, skips unavailable agents, and Escape dismisses without sending", async () => {
  const { input, send } = await mountGroup("", 70);
  await write(input, "@");
  expect(document.querySelectorAll('[role="option"]')).toHaveLength(74);
  expect(document.querySelector('[role="listbox"]')?.className).toContain(
    "overflow-y-auto",
  );
  await key(input, "ArrowDown");
  expect(input.getAttribute("aria-activedescendant")).toBe(
    "conversation-mention-2",
  );
  await key(input, "Escape");
  expect(document.querySelector("[data-mention-popup]")).toBeNull();
  expect(send).not.toHaveBeenCalled();
  await write(input, "@unmatched");
  expect(document.querySelectorAll('[role="option"]')).toHaveLength(0);
  expect(
    document.querySelector('[role="listbox"] [role="status"]'),
  ).toBeTruthy();
  await key(input, "Enter");
  expect(send).not.toHaveBeenCalled();
});
it("does not choose on IME Enter and reselecting a mention does not remove its target", async () => {
  const { input, drafts } = await mountGroup();
  await write(input, "@Ass");
  await key(input, "Enter", true);
  expect(input.value).toBe("@Ass");
  await key(input, "Enter");
  expect(drafts.at(-1)?.targets).toEqual(["ai"]);
  await write(input, "@Assistant @Ass");
  await key(input, "Enter");
  expect(drafts.at(-1)?.targets).toEqual(["ai"]);
});
async function mount(send = vi.fn(async () => {})) {
  function Test() {
    const [draft, setDraft] = useState<ComposerDraft>({
      prompt: "hello",
      attachments: [],
    });
    return (
      <Composer
        endpoint="/workspaces/1/conversations/2"
        draft={draft}
        onChange={setDraft}
        onSend={send}
        disabled={false}
        busy={false}
        onStop={() => {}}
        group={false}
        agents={[]}
      />
    );
  }
  await act(async () => root.render(<Test />));
  return send;
}
it("defaults to Enter sending while modifiers, Shift and composition do not accidentally send", async () => {
  const send = await mount(),
    input = host.querySelector("textarea")!;
  await act(async () =>
    input.dispatchEvent(
      new KeyboardEvent("keydown", {
        key: "Enter",
        bubbles: true,
        isComposing: true,
      }),
    ),
  );
  await act(async () =>
    input.dispatchEvent(
      new KeyboardEvent("keydown", {
        key: "Enter",
        bubbles: true,
        shiftKey: true,
      }),
    ),
  );
  expect(send).not.toHaveBeenCalled();
  input.setSelectionRange(2, 2);
  await act(async () =>
    input.dispatchEvent(
      new KeyboardEvent("keydown", {
        key: "Enter",
        bubbles: true,
        ctrlKey: true,
        cancelable: true,
      }),
    ),
  );
  expect(input.value).toBe("he\nllo");
  expect(send).not.toHaveBeenCalled();
  await act(async () =>
    input.dispatchEvent(
      new KeyboardEvent("keydown", {
        key: "Enter",
        bubbles: true,
        cancelable: true,
      }),
    ),
  );
  expect(send).toHaveBeenCalledOnce();
});
it("restores Ctrl+Enter mode in the send button and persists upper grip height with keyboard access", async () => {
  localStorage.setItem("ui.chat.sendKey", "ctrl-enter");
  const send = await mount(),
    input = host.querySelector("textarea")!;
  expect(host.querySelector('button[type="submit"]')?.textContent).toContain(
    "Ctrl+Enter",
  );
  expect(localStorage.getItem("ui.chat.sendKey")).toBe("ctrl-enter");
  await act(async () =>
    input.dispatchEvent(
      new KeyboardEvent("keydown", { key: "Enter", bubbles: true }),
    ),
  );
  expect(send).not.toHaveBeenCalled();
  await act(async () =>
    input.dispatchEvent(
      new KeyboardEvent("keydown", {
        key: "Enter",
        ctrlKey: true,
        bubbles: true,
        cancelable: true,
      }),
    ),
  );
  expect(send).toHaveBeenCalledOnce();
  const grip = host.querySelector('[role="slider"]')!;
  await act(async () =>
    grip.dispatchEvent(
      new KeyboardEvent("keydown", {
        key: "ArrowUp",
        bubbles: true,
        cancelable: true,
      }),
    ),
  );
  expect(input.style.height).toBe("136px");
  expect(localStorage.getItem("ui.chat.composerHeight")).toBe("136");
  expect(input.className).toContain("resize-none");
});

it("uploads beyond legacy attachment count and size ceilings through the authoritative server",async()=>{
 const uploads=vi.fn(async()=>new Response(JSON.stringify({file_id:"new-file",name:"uploaded.txt",mime:"text/plain",size:33*1024*1024}),{headers:{"content-type":"application/json"}}));vi.stubGlobal("fetch",uploads);
 let latest:ComposerDraft={prompt:"",attachments:Array.from({length:10},(_,i)=>({file_id:String(i),name:`file-${i}.txt`}))};
 function Harness(){const[draft,setDraft]=useState(latest);return <Composer endpoint="/workspaces/1/conversations/2" draft={draft} onChange={next=>{latest=next;setDraft(next)}} onSend={async()=>{}} disabled={false} busy={false} onStop={()=>{}} group={false} agents={[]}/>;}
 await act(async()=>root.render(<Harness/>));
 const file=new File(["sample"],"large.txt",{type:"text/plain"});Object.defineProperty(file,"size",{value:33*1024*1024});const input=host.querySelector<HTMLInputElement>('input[type="file"]')!;Object.defineProperty(input,"files",{configurable:true,value:[file]});
 await act(async()=>{input.dispatchEvent(new Event("change",{bubbles:true}));});
 expect(uploads).toHaveBeenCalledTimes(1);expect(latest.attachments).toHaveLength(11);expect(host.querySelector('[role="alert"]')).toBeNull();
});

it("keeps typing while files upload, adds each as it lands and sends only when all are in", async () => {
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  const finish: Array<(name: string) => void> = [];
  vi.stubGlobal("fetch", vi.fn(() => new Promise<Response>(resolve => finish.push(name =>
    resolve(new Response(JSON.stringify({ file_id: name, name, mime: "text/plain", size: 1 }), { headers: { "content-type": "application/json" } }))))));
  const send = vi.fn(async () => {});
  let latest: ComposerDraft = { prompt: "", attachments: [] };
  function Harness() {
    const [draft, setDraft] = useState(latest);
    return <Composer endpoint="/workspaces/1/conversations/2" draft={draft} onChange={next => { latest = next; setDraft(next); }} onSend={send} disabled={false} busy={false} onStop={() => {}} group={false} agents={[]} />;
  }
  await act(async () => root.render(<Harness />));
  const files = host.querySelector<HTMLInputElement>('input[type="file"]')!;
  Object.defineProperty(files, "files", { configurable: true, value: [new File(["a"], "a.txt"), new File(["b"], "b.txt")] });
  await act(async () => { files.dispatchEvent(new Event("change", { bubbles: true })); });
  const input = host.querySelector("textarea")!;
  const submit = () => host.querySelector<HTMLButtonElement>('button[type="submit"]')!;
  // Uploading: the box, the attach button and the file input stay usable; sending waits.
  expect(input.disabled).toBe(false);
  expect(files.disabled).toBe(false);
  expect(host.querySelector('[role="status"]')?.textContent).toContain("a.txt");
  await write(input, "看看这两个文件");
  expect(latest.prompt).toBe("看看这两个文件");
  expect(submit().disabled).toBe(true);
  await key(input, "Enter");
  expect(send).not.toHaveBeenCalled();
  // The first file lands and joins the draft without losing what was typed.
  await act(async () => { finish.shift()!("a.txt"); });
  await vi.waitFor(() => expect(latest.attachments.map(a => a.name)).toEqual(["a.txt"]));
  expect(latest.prompt).toBe("看看这两个文件");
  expect(submit().disabled).toBe(true);
  await vi.waitFor(() => expect(finish).toHaveLength(1));
  await act(async () => { finish.shift()!("b.txt"); });
  await vi.waitFor(() => expect(latest.attachments.map(a => a.name)).toEqual(["a.txt", "b.txt"]));
  expect(host.querySelector('[role="status"]')).toBeNull();
  expect(submit().disabled).toBe(false);
  await key(input, "Enter");
  expect(send).toHaveBeenCalledTimes(1);
});

it("cleans up a cancelled upload and skips a cancelled file that has not started", async () => {
  let finishUpload: (response: Response) => void = () => {};
  const upload = vi.fn((_url: string, init: RequestInit) => {
    if (init.method === "DELETE") return Promise.resolve(new Response(null, { status: 204 }));
    return new Promise<Response>(resolve => { finishUpload = resolve; });
  });
  vi.stubGlobal("fetch", upload);
  const change = vi.fn();
  const send = vi.fn(async () => {});
  await act(async () => root.render(<Composer endpoint="/workspaces/1/conversations/2"
    draft={{ prompt: "Kept text", attachments: [] }} onChange={change} onSend={send}
    disabled={false} busy={false} onStop={() => {}} group={false} agents={[]} />));
  const files = host.querySelector<HTMLInputElement>('input[type="file"]')!;
  Object.defineProperty(files, "files", { value: [new File(["a"], "active.txt"), new File(["b"], "waiting.txt")] });
  await act(async () => { files.dispatchEvent(new Event("change", { bubbles: true })); });
  expect(upload).toHaveBeenCalledTimes(1);
  await act(async () => {
    host.querySelector<HTMLButtonElement>('button[aria-label$="waiting.txt"]')!.click();
    host.querySelector<HTMLButtonElement>('button[aria-label$="active.txt"]')!.click();
  });
  expect(host.querySelector<HTMLButtonElement>('button[type="submit"]')!.disabled).toBe(false);
  await act(async () => finishUpload(new Response(JSON.stringify({ file_id: "22", name: "active.txt" }), {
    headers: { "content-type": "application/json" },
  })));
  const [post, cancel] = upload.mock.calls;
  expect(post![0]).toMatch(/\/api\/workspaces\/1\/conversations\/2\/file-uploads\/[a-f0-9-]+$/);
  expect(post![1].method).toBe("POST");
  expect(cancel![0]).toBe(post![0]);
  expect(cancel![1].method).toBe("DELETE");
  expect(upload).toHaveBeenCalledTimes(2);
  expect(change).not.toHaveBeenCalled();
});

it("recovers a committed upload after its response is lost", async () => {
  const transfer = vi.fn(async (_url: string, options: RequestInit) => {
    if (options.method === "POST") throw new TypeError("lost upload response");
    return new Response(JSON.stringify({ state: "uploaded", attachment: { file_id: "42", name: "recovered.txt" } }), {
      headers: { "content-type": "application/json" },
    });
  });
  vi.stubGlobal("fetch", transfer);
  const { drafts } = await mountGroup("Kept");
  const fileInput = host.querySelector<HTMLInputElement>('input[type="file"]')!;
  Object.defineProperty(fileInput, "files", { value: [new File(["x"], "recovered.txt")] });
  await act(async () => { fileInput.dispatchEvent(new Event("change", { bubbles: true })); });
  expect(drafts.at(-1)?.attachments).toEqual([{ file_id: "42", name: "recovered.txt" }]);
  expect(transfer).toHaveBeenCalledTimes(2);
  expect(transfer.mock.calls[0]![0]).toBe(transfer.mock.calls[1]![0]);
});

it("recovers an upload receipt after reloading without uploading the bytes again", async () => {
  const path = "/workspaces/1/conversations/2";
  const id = "00000000-0000-4000-8000-000000000001";
  const journal = `ui.chat.uploads:3:${path}`;
  sessionStorage.setItem(journal, JSON.stringify({ [id]: "upload" }));
  const transfer = vi.fn(async () => new Response(JSON.stringify({
    state: "uploaded", attachment: { file_id: "42", name: "reopened.txt" },
  }), { headers: { "content-type": "application/json" } }));
  vi.stubGlobal("fetch", transfer);
  const change = vi.fn();
  await act(async () => root.render(<Composer endpoint={path} uploadOwner="3"
    draft={{ prompt: "Kept", attachments: [] }} onChange={change} onSend={async () => {}}
    disabled={false} busy={false} onStop={() => {}} group={false} agents={[]}
  />));
  expect(change).toHaveBeenCalledWith({ prompt: "Kept", attachments: [{ file_id: "42", name: "reopened.txt" }] });
  expect(transfer).toHaveBeenCalledTimes(1);
  expect(transfer).toHaveBeenCalledWith(`/api${path}/file-uploads/${id}`, expect.objectContaining({ credentials: "same-origin" }));
  expect(sessionStorage.getItem(journal)).toBeNull();
});

it("removes a draft attachment without overwriting text typed during deletion", async () => {
  let finish: (() => void) | undefined;
  vi.stubGlobal("fetch", vi.fn(() => new Promise<Response>(resolve => {
    finish = () => resolve(new Response(null, { status: 204 }));
  })));
  let latest: ComposerDraft = {
    prompt: "Original",
    attachments: [{ file_id: "1", name: "first.txt" }, { file_id: "2", name: "second.txt" }],
  };
  function Harness() {
    const [draft, setDraft] = useState(latest);
    return <Composer endpoint="/workspaces/1/conversations/2" draft={draft}
      onChange={next => { latest = next; setDraft(next); }} onSend={async () => {}}
      disabled={false} busy={false} onStop={() => {}} group={false} agents={[]} />;
  }
  await act(async () => root.render(<Harness />));
  await act(async () => host.querySelector<HTMLButtonElement>('button[aria-label$="first.txt"]')!.click());
  await write(host.querySelector("textarea")!, "Edited while removing");
  await act(async () => finish!());
  expect(latest.prompt).toBe("Edited while removing");
  expect(latest.attachments.map(file => file.file_id)).toEqual(["2"]);
});

it.each([
  ["enter", "queue", {}, { metaKey: true }, ["queue", "steer"]],
  ["ctrl-enter", "steer", { ctrlKey: true }, { ctrlKey: true, altKey: true }, ["steer", "queue"]],
] as const)("routes working shortcuts for %s with %s selected and ignores composition", async (
  sendKey, workingKey, primary, secondary, expected,
) => {
  localStorage.setItem("ui.chat.sendKey", sendKey);
  localStorage.setItem("ui.chat.workingSendKey", workingKey);
  const onAction = vi.fn(), onHead = vi.fn(), onSend = vi.fn();
  const render = (prompt: string) => act(async () => root.render(
    <Composer endpoint="/workspaces/1/conversations/2" group={false} agents={[]}
      draft={{ prompt, attachments: [] }} onChange={() => {}} onSend={onSend}
      serverQueue={{ canSteer: true, canSteerHead: true, onAction, onHead }}
      current={{ state: "running" }} busy={false} disabled={false} onStop={() => {}} />,
  ));
  await render("Keep this text");
  const input = host.querySelector("textarea")!;
  const enter = (modifiers: KeyboardEventInit) => act(async () => {
    input.dispatchEvent(new KeyboardEvent("keydown", {
      key: "Enter", bubbles: true, cancelable: true, ...modifiers,
    }));
  });
  await enter({ ...primary, isComposing: true });
  expect(onAction).not.toHaveBeenCalled();
  await enter(primary);
  await enter(secondary);
  expect(onAction.mock.calls.map(([action]) => action)).toEqual(expected);
  expect(onSend).not.toHaveBeenCalled();
  await render("");
  await enter(primary);
  expect(onHead).not.toHaveBeenCalled();
  await enter(secondary);
  expect(onHead).toHaveBeenCalledOnce();
});
