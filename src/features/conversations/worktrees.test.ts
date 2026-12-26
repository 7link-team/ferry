import { expect, it } from "vitest";
import { canCommit, canMutate, commitAge, creation, probeInput, refSearchPath, treeStatus, canManageTree, managementRequest, orphanEvidenceText, reasonText, wt, type Diff, type Tree } from "./worktrees";

const draft = { kind: "private", title: " A ", agent_id: "2", state: "active", agent_ids: [], member_ids: [], native_session_id: "", permission: "on_request" };
const head = "a".repeat(40);
const input = { host_id: "5", cwd: "/repo", start_ref: "HEAD", agent_ids: ["2"] };
const probe = { supported: true as const, head_oid: head, probe_token: "proof", relative_dir: "", refs: [] };
it("encodes a literal search separately from the preview and bounds the query", () => {
  const path = refSearchPath("/worktrees/probe", "-*[&x=y");
  expect(new URL(path!, "https://example.invalid").searchParams.get("ref_search")).toBe("-*[&x=y");
  expect(refSearchPath("/worktrees/probe", "界".repeat(86))).toBeNull();
  expect(refSearchPath("/worktrees/probe", "line\nfeed")).toBeNull();
});
it("formats the age of the frozen commit in the active locale", () => {
  expect(commitAge(0, 172_800_000, "en-US")).toBe("2 days ago");
  expect(commitAge(120, 0, "en-US")).toBe("in 2 minutes");
});
it("sends only the frozen fields for each creation kind", () => {
  expect(probeInput(draft, "5", "/repo", "HEAD")).toEqual(input);
  const common = { title: "A", host_id: "5", cwd: "/repo", worktree: { probe_token: "proof", start_ref: "HEAD", start_oid: head } };
  expect(creation(draft, input, probe)).toEqual({ ...common, kind: "private", agent_id: "2" });
  const group = { kind: "group", member_ids: ["7"], agent_modes: { "2": "request" }, agent_ids: ["2","3"] };
  expect(creation({ ...draft, ...group }, { ...input, agent_ids: group.agent_ids }, probe)).toEqual({ ...common, ...group });
});
it("refuses native import, invalid groups, short refs and byte overflow before probing", () => {
  for (const row of [{ ...draft, native_session_id: "secret" }, ...[[], ["2","2"], Array.from({length:9}, (_,i)=>String(i+1))].map(agent_ids => ({kind:"group",agent_ids}))])
    expect(probeInput(row, "5", "/repo", "HEAD")).toBeNull();
  for (const ref of ["main", "-x", "HEAD~1", "refs/heads/a..b", "refs/heads/" + "界".repeat(82), head.toUpperCase()])
    expect(probeInput(draft, "5", "/repo", ref)).toBeNull();
  for (const ref of [head, "a".repeat(64), "refs/remotes/origin/main", "refs/heads/界"])
    expect(probeInput(draft, "5", "D:\\repo", ref)?.start_ref).toBe(ref);
  for (const cwd of ["", "relative", "/a\0", "/"+"界".repeat(1366)]) expect(probeInput(draft,"5",cwd,"HEAD")).toBeNull();
});
const tree: Tree = { id:"3", host_id:"5", chat_agent_id:"0", branch:"worktree/c1-w3", current:true, version:1, state:"ready", head_oid:head };
const diff: Diff = { head_oid:head, index_token:"index", truncated:false, files:[{kind:"staged",path:"a",binary:false}] };
it("allows omitted patches when the staged list is complete", () => {
  const preview: Diff = { ...diff, truncated:true, staged_complete:true,
    files:[{kind:"staged",path:"a",binary:false,size_bytes:1000,omitted:"file_limit"}] };
  expect(canCommit(tree,preview,"ok")).toBe(true);
  expect(canCommit(tree,{...preview,truncated:false,staged_complete:false},"ok")).toBe(false);
});
it("describes orphan evidence without enabling change actions", () => {
  const orphan = { ...tree, state:"orphaned", orphan_evidence_supported:true };
  expect(canMutate(orphan)).toBe(false);
  expect(canManageTree(orphan,"recheck")).toBe(false);
  expect(orphanEvidenceText({branch:"ahead",place:"other_directory"}))
    .toEqual([wt("orphanBranchAhead"),wt("orphanPlaceOther")]);
  expect(orphanEvidenceText({branch:"unknown",place:"runner_unreachable"}))
    .toEqual([wt("orphanBranchUnknown"),wt("orphanRunnerUnreachable")]);
});
it("requires a complete staged preview, matching HEAD and 1–500 trimmed Unicode scalars", () => {
  expect(canCommit(tree,diff,"  "+"😀".repeat(500))).toBe(true);
  for (const text of [" ", "x\0", "\ud800", "😀".repeat(501)]) expect(canCommit(tree,diff,text)).toBe(false);
  for (const change of [{files:[]},{files:[{kind:"unstaged",path:"b",binary:false}]},{truncated:true},{head_oid:"b".repeat(40)},{index_token:""}])
    expect(canCommit(tree,{...diff,...change},"ok")).toBe(false);
});
it("locks unknown states, actions, reasons and unresolved operations", () => {
  const op = { operation_id:"4", version:1, operation_version:1, action:"commit", state:"issued" };
  expect(treeStatus({...tree,operation:op})).toBe("committing");
  expect(treeStatus({...tree,operation:{...op,state:"recovering"}})).toBe("recovering");
  for (const change of [{state:"future"},{state:"orphaned"},{state:"removed"},{error_code:"future"},{operation:op},{operation:{...op,state:"other"}},{operation:{...op,state:"failed",action:"other"}}])
    expect(canMutate({...tree,...change})).toBe(false);
  expect(canMutate({...tree,operation:{...op,action:"remove",state:"failed",error_code:"unsafe"}})).toBe(true);
});

it("distinguishes movement, verification and terminal summaries after a reload", () => {
  const op = {operation_id:"8",version:2,operation_version:1,action:"remove",state:"issued"};
  for (const flags of [{},{recheck_only:true},{recheck_only:false}]) {
    expect(treeStatus({...tree,operation:{...op,...flags}})).toBe("recovering");
    expect(treeStatus({...tree,state:"removed",operation:{...op,...flags,state:"succeeded"}})).toBe("removed");
  }
  for (const [action,state] of [["recycle","recycling"],["restore","restoring"]] as const) {
    const moving = {...tree,state,operation:{...op,action}};
    expect(treeStatus(moving)).toBe(state);
    expect(canMutate(moving)).toBe(false);
    expect(treeStatus({...moving,operation:{...op,action,state:"recovering"}})).toBe("recovering");
  }
  for (const code of ["occupied","cross_volume","unsafe","diverged","protected"]) expect(reasonText(code)).toBe(wt(code));
});

it("requires advertised moves, never deletes as a fallback and limits historical trees", () => {
  const ready = {...tree,recycle_supported:true};
  const bin = {...ready,state:"recycled",current:false};
  expect(canManageTree(tree,"recycle")).toBe(false);
  expect(canManageTree({...bin,recycle_supported:false},"restore")).toBe(false);
  expect(canManageTree({...ready,head_oid:"abcd"},"recycle")).toBe(false);
  expect(canManageTree(ready,"restore")).toBe(false);
  expect(canManageTree(bin,"recycle")).toBe(false);
  expect(canManageTree({...ready,state:"failed"},"recheck")).toBe(true);
  expect(canManageTree({...ready,state:"failed"},"head")).toBe(false);
  expect(canManageTree(bin,"head")).toBe(true);
  expect(canCommit({...ready,current:false},diff,"ok")).toBe(false);
  for (const state of ["pending","restoring","recycling","removed","orphaned","future"]) {
    for (const action of ["recheck","recycle","restore","head"] as const)
      expect(canManageTree({...ready,state},action)).toBe(false);
  }
  for (const action of ["recycle","restore","recheck"] as const) {
    const request = managementRequest("/trees/3",42,action);
    const check = action === "recheck";
    expect(request.path).toBe(check ? "/trees/3" : "/trees/3/"+action);
    expect(request.options.method).toBe(check ? "DELETE" : "POST");
    expect(JSON.parse(request.options.body)).toEqual({version:42,confirm:true,request_id:expect.stringMatching(/^[0-9a-f-]{36}$/),
      ...(check && {recheck_only:true})});
  }
});
