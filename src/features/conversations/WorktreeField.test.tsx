import { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import { WorktreeField } from "./WorktreeField";

it("keeps HEAD until a choice and drops superseded literal search answers", async () => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT:true });
  vi.useFakeTimers();
  const form = document.createElement("form");
  document.body.append(form);
  const root = createRoot(form);
  const searches = new Map<string, (names: string[]) => void>();
  const json = (value:unknown) => new Response(JSON.stringify(value), { headers:{"Content-Type":"application/json"} });
  const oid = "a".repeat(40);
  const requests: string[] = [];
  const preview = (names: string[]) => json({
    supported:true, head_oid:oid, relative_dir:"", probe_token:"proof",
    refs:names.map(name => ({ name, oid })),
    base_info:{ default_ref:"refs/remotes/origin/stable", current_ref:"refs/heads/current", refs_truncated:true },
  });
  vi.stubGlobal("fetch", async (url:string, options:RequestInit) => {
    if (url.includes("/worktrees/probe")) {
      const query = new URL(url, "https://example.invalid").searchParams.get("ref_search");
      if (query !== null) return new Promise<Response>(resolve => searches.set(query, names => resolve(preview(names))));
      requests.push(JSON.parse(String(options.body)).start_ref);
      return preview([]);
    }
    const items = url.includes("/nodes?") ? [{id:"5",name:"Runner",state:"online"}] : [{id:"2",runtime:"codex",host_id:"5"}];
    return json({items,total:items.length,page:1,page_size:200});
  });
  const change = (input: HTMLInputElement, value: string) => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,"value")!.set!.call(input,value);
    input.dispatchEvent(new Event("input",{bubbles:true}));
  };
  const wait = () => act(async () => { await vi.advanceTimersByTimeAsync(300); });
  try {
    await act(async () => root.render(<WorktreeField workspace="1" readOnly={false}
      draft={{kind:"private",agent_id:"2"}} onCreated={vi.fn()} onValidityChange={vi.fn()}/>));
    await act(async () => form.querySelector<HTMLInputElement>("[data-worktree-switch]")!.click());
    await act(async () => {
      const host = form.querySelector<HTMLSelectElement>("[data-worktree-host]")!;
      host.value = "5";
      host.dispatchEvent(new Event("change",{bubbles:true}));
      change(form.querySelector("[data-worktree-cwd]")!, "/repo");
    });
    await wait();
    expect(requests).toEqual(["HEAD"]);
    expect(form.querySelector("[data-worktree-default]")?.textContent).toContain("refs/remotes/origin/stable");
    expect(form.querySelector("[data-worktree-current]")?.textContent).toContain("refs/heads/current");
    const search = form.querySelector<HTMLInputElement>("[data-worktree-ref-search]")!;
    await act(async () => change(search, "old"));
    expect(searches.size).toBe(0);
    await wait();
    await act(async () => change(search, "new"));
    await wait();
    await act(async () => searches.get("new")!(["refs/heads/new", "refs/heads/also-new"]));
    await act(async () => searches.get("old")!(["refs/heads/old"]));
    const choices = Array.from(form.querySelectorAll<HTMLButtonElement>("[data-worktree-ref-choice]"));
    expect(choices.map(choice => choice.textContent)).toEqual(["refs/heads/new", "refs/heads/also-new"]);
    expect(form.querySelector("[data-worktree-ref-results] [role=status]")?.textContent).toBeTruthy();
    await act(async () => choices[0]!.click());
    await wait();
    expect(requests).toEqual(["HEAD", "refs/heads/new"]);
    expect(form.querySelector<HTMLInputElement>("[data-worktree-ref]")?.value).toBe("refs/heads/new");
  } finally {
    await act(async () => root.unmount());
    form.remove();
    vi.unstubAllGlobals();
    vi.useRealTimers();
  }
});

it("invalidates a late probe and resends the frozen creation only after a click", async () => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT:true });
  vi.useFakeTimers();
  const form = document.createElement("form");
  document.body.append(form);
  const root = createRoot(form);
  const ordinary = vi.fn((event:Event) => event.preventDefault());
  const parent = document.createElement("div");
  document.body.append(parent);
  parent.append(form);
  parent.addEventListener("submit",ordinary);
  const created = vi.fn();
  const validity = vi.fn();
  const writes:string[] = [];
  const probes:((value:Response)=>void)[] = [];
  const json = (value:unknown) => new Response(JSON.stringify(value), { headers:{"Content-Type":"application/json"} });
  vi.stubGlobal("fetch", async (url:string, options:RequestInit) => {
    if (url.endsWith("/worktrees/probe")) return new Promise<Response>(resolve => probes.push(resolve));
    if (url.endsWith("/worktrees")) {
      writes.push(String(options.body));
      if (writes.length===1) throw new TypeError("disconnected");
      return json({id:"9"});
    }
    const items = url.includes("/nodes?") ? [{id:"5",name:"Runner",state:"online"}] :
      [{id:"2",runtime:"codex",host_id:"5"},{id:"3",runtime:"codex",host_id:"5"}];
    return json({items,total:items.length,page:1,page_size:200});
  });
  const render = (id:string) => act(async () => root.render(<WorktreeField workspace="1" readOnly={false}
    draft={{kind:"private",agent_id:id}} onCreated={created} onValidityChange={validity}/>));
  const submit = () => form.dispatchEvent(new Event("submit",{bubbles:true,cancelable:true}));
  const preview = (key:string) => json({supported:true,head_oid:key.repeat(40),relative_dir:"",probe_token:key,refs:[]});
  try {
    await render("2");
    submit();
    expect(ordinary).toHaveBeenCalledTimes(1);
    await act(async () => form.querySelector<HTMLInputElement>("[data-worktree-switch]")!.click());
    await act(async () => {
      const host = form.querySelector<HTMLSelectElement>("select")!;
      host.value="5";
      host.dispatchEvent(new Event("change",{bubbles:true}));
      const cwd = form.querySelector<HTMLInputElement>("[data-worktree-cwd]")!;
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,"value")!.set!.call(cwd,"/repo");
      cwd.dispatchEvent(new Event("input",{bubbles:true}));
    });
    await act(async () => { await vi.advanceTimersByTimeAsync(350); });
    await render("3");
    expect(validity).toHaveBeenLastCalledWith(true);
    submit();
    expect(ordinary).toHaveBeenCalledTimes(1);
    expect(writes).toHaveLength(0);
    await act(async () => { await vi.advanceTimersByTimeAsync(350); });
    expect(probes).toHaveLength(2);
    await act(async () => probes[1]!(preview("b")));
    await act(async () => probes[0]!(preview("a")));
    expect(form.querySelector("[data-worktree-preview]")?.textContent).toContain("b".repeat(40));
    await act(async () => { submit(); });
    expect(writes).toHaveLength(1);
    expect(JSON.parse(writes[0]!)).toMatchObject({agent_id:"3",worktree:{probe_token:"b"}});
    await act(async () => form.querySelector<HTMLButtonElement>("[data-worktree-resend]")!.click());
    expect(writes).toEqual([writes[0],writes[0]]);
    expect(created).toHaveBeenCalledWith("9");
    expect(ordinary).toHaveBeenCalledTimes(1);
  } finally {
    await act(async () => root.unmount());
    parent.remove();
    vi.unstubAllGlobals();
    vi.useRealTimers();
  }
});
