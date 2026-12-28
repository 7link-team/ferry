import { useCallback, useEffect, useRef, useState } from "react";
import { AlertDialog, Dialog } from "radix-ui";
import { api, ApiError, errorText } from "../../shared/api/api";
import { listResource } from "../../shared/api/resource";
import { watchPageResume } from "../../shared/api/use-auto-refresh";
import { commonText } from "../../shared/i18n/i18n";
import { currentLocale, localizedPath } from "../../shared/i18n/locale";
import { Button } from "../../shared/ui/button";
import { AutoField } from "../../shared/forms/auto-form";
import { reviewApi, rt, type DiffSnapshot } from "../result-review/api";
import { canCommit, canManageTree, canMutate, kinds, managementRequest, orphanEvidenceText, reasonText, send, treeStatus, worktreeStatusKinds, writeRequest, wt,
  type Diff, type ManagementAction, type Operation, type OrphanEvidence, type Tree, type WorktreeStatus } from "./worktrees";

interface Props {
  workspace: string;
  endpoint: string;
  permissions: Set<string>;
  connected: boolean;
  detaching: string;
  trees: Tree[];
  setTrees: (rows:Tree[]) => void;
  setTreesReady: (ready:boolean) => void;
  reload: number;
  data: {
    version: number;
    owner_id: string;
    viewer_id: string;
    kind: string;
    agents: { id:string; name:string; added_by?:string; removing?:boolean }[];
  };
}
type IndexAction = "stage" | "unstage";
type Action = "commit" | ManagementAction | "retry" | IndexAction;
const isIndex = (action: Action) => action === "stage" || action === "unstage";
const button = "min-h-11 min-w-11 max-w-full h-auto whitespace-normal [overflow-wrap:anywhere]";
const retryLabel = () => commonText("common.retry");
const label = (action: Action) => action === "retry" ? retryLabel() : wt(action === "recycle" ? "remove" : action);

const reviewRefused = (cause: unknown) => cause instanceof ApiError && [401, 403, 404].includes(cause.status);

function WorktreeReviewAction({ workspace, id, path, canCreate, disabled }: {
  workspace: string; id: string; path: string; canCreate: boolean; disabled: boolean;
}) {
  const [existing, setExisting] = useState<string>();
  const [canOpen, setCanOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const link = useRef<HTMLAnchorElement>(null);
  const creating = useRef<AbortController | null>(null);
  const href = (review: string) => localizedPath(`/workspaces/${encodeURIComponent(workspace)}/result-reviews/${encodeURIComponent(review)}`, currentLocale());

  useEffect(() => {
    const controller = new AbortController();
    const { signal } = controller;
    setExisting(undefined);
    setCanOpen(false);
    setError("");
    void (async () => {
      try {
        const reviews = await reviewApi.forWorktree(workspace, id, signal);
        if (signal.aborted || !Array.isArray(reviews)) return;
        const review = reviews.find(item => item.state === "open") ?? reviews[0];
        if (review) { setExisting(review.id); return; }
        if (!canCreate) return;
        const result = await api<DiffSnapshot>(`${path}/diff?view=result`, { signal });
        // Older servers can return the layered diff even when asked for a result.
        if (!signal.aborted && result.base_oid && result.result_oid && Array.isArray(result.files))
          setCanOpen(result.files.length > 0 || result.truncated === true);
      } catch (cause) {
        if (!signal.aborted && !reviewRefused(cause)) setError(errorText(cause));
      }
    })();
    return () => controller.abort();
  }, [workspace, id, path, canCreate]);

  useEffect(() => () => creating.current?.abort(), []);

  async function start() {
    if (creating.current || disabled || !canCreate || !canOpen) return;
    const controller = new AbortController();
    creating.current = controller;
    setBusy(true);
    setError("");
    try {
      const review = await reviewApi.create(workspace, { subject_kind: "worktree", subject_id: id }, controller.signal);
      if (!controller.signal.aborted && link.current) {
        link.current.href = href(review.id);
        link.current.click();
      }
    } catch (cause) {
      if (controller.signal.aborted) return;
      if (reviewRefused(cause)) setCanOpen(false);
      else setError(errorText(cause));
    } finally {
      creating.current = null;
      if (!controller.signal.aborted) setBusy(false);
    }
  }

  if (existing) return <Button asChild variant="outline" className={button}>
    <a data-worktree-review href={href(existing)}>{rt("title")}</a>
  </Button>;
  return <>
    {canOpen && canCreate && <>
      <a ref={link} hidden aria-hidden />
      <Button data-worktree-review variant="outline" className={button} disabled={disabled || busy}
        onClick={() => void start()}>{rt("title")}</Button>
    </>}
    {error && <p role="alert" className="basis-full text-destructive">{error}</p>}
  </>;
}

export function ConversationWorktrees({ workspace, endpoint, permissions, data, connected, detaching, trees, setTrees, setTreesReady, reload }: Props) {
  const url = endpoint + "/worktrees";
  const [online, setOnline] = useState(() => navigator.onLine !== false);
  const offline = !online || !connected;
  const [open, setOpen] = useState(false);
  const panel = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const viewport = window.visualViewport;
    if (!open || !viewport) return;
    function resize() {
      if (!panel.current || !viewport) return;
      panel.current.style.top = viewport.offsetTop + "px";
      panel.current.style.height = viewport.height + "px";
    }
    resize();
    viewport.addEventListener("resize",resize);
    viewport.addEventListener("scroll",resize);
    return () => {
      viewport.removeEventListener("resize",resize);
      viewport.removeEventListener("scroll",resize);
    };
  }, [open]);
  const [choice, setChoice] = useState("");
  const [loading, setLoading] = useState(true);
  const [listError, setListError] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [preview, setPreview] = useState<{id:string; version:number; result:Diff | WorktreeStatus}>();
  const [messages, setMessages] = useState<Record<string,string>>({});
  const [confirm, setConfirm] = useState<{action:Action; id:string; version:number}>();
  const [retry, setRetry] = useState<{id:string; action:Action; request:ReturnType<typeof writeRequest>}>();
  const [needsHead, setNeedsHead] = useState(new Set<string>());
  const [checkedVersions, setCheckedVersions] = useState(new Map<string,number>());
  const pages = useRef(new Map<string,number>());
  const reading = useRef<AbortController | null>(null);
  const sending = useRef(false);
  const refresh = useCallback(async (headId?:string) => {
    reading.current?.abort();
    const controller = new AbortController();
    reading.current = controller;
    setConfirm(undefined);
    setLoading(true);
    setTreesReady(false);
    try {
      const rows: Tree[] = [];
      const nextPages = new Map<string,number>();
      const targetPage = headId ? pages.current.get(headId) : undefined;
      if (headId && !targetPage) throw new Error(wt("failed"));
      for (let page = 1; ; page++) {
        const result = await listResource<Tree>(workspace,"conversations",{
          page,page_size:100,...(page === targetPage && {refresh_head:headId}),
        },controller.signal,url);
        if (controller.signal.aborted) return;
        if (!Array.isArray(result.items)) throw new Error(wt("failed"));
        for (const item of result.items) {
          if (nextPages.has(item.id)) throw new Error(commonText("common.refresh"));
          nextPages.set(item.id,page);
        }
        rows.push(...result.items);
        if (!result.items.length || page * result.page_size >= result.total) break;
      }
      if (headId) {
        const checked = rows.find(row => row.id === headId);
        if (!checked || nextPages.get(headId) !== targetPage) throw new Error(commonText("common.refresh"));
        setCheckedVersions(old => new Map(old).set(headId,checked.version));
        setNeedsHead(old => { const ids = new Set(old); ids.delete(headId); return ids; });
      }
      pages.current = nextPages;
      setTrees(rows);
      setTreesReady(true);
      setListError("");
      return rows;
    } catch (e) {
      if (controller.signal.aborted) return;
      if (!headId && e instanceof ApiError && e.status === 404) { setTrees([]); setListError(""); }
      else setListError(errorText(e));
      setPreview(undefined);
      setConfirm(undefined);
    } finally {
      if (!controller.signal.aborted) setLoading(false);
    }
  }, [workspace,url,setTrees,setTreesReady]);
  useEffect(() => {
    void refresh();
    return () => reading.current?.abort();
  }, [refresh,data.version,connected,reload]);
  useEffect(() => {
    function disconnect() { setOnline(false); setConfirm(undefined); }
    function reconnect() { setOnline(true); }
    const stop = watchPageResume(() => void refresh());
    window.addEventListener("offline",disconnect);
    window.addEventListener("online",reconnect);
    return () => {
      stop();
      window.removeEventListener("offline",disconnect);
      window.removeEventListener("online",reconnect);
    };
  }, [refresh]);

  const current = trees.filter(t => t.current);
  const history = trees.filter(t => !t.current);
  const selected = trees.find(t => t.id === (retry?.id ?? choice)) ?? current[0] ?? history[0];
  if (!selected) return null;
  const tree: Tree = selected;
  const agent = (row: Tree) => row.current ? data.agents?.find(a => a.id === row.chat_agent_id) : undefined;
  const owner = !!data.viewer_id && data.owner_id === data.viewer_id;
  const sponsor = data.kind === "private" ? owner : !!data.viewer_id && agent(tree)?.added_by === data.viewer_id;
  const hostAccess = permissions.has("conversations.read") && permissions.has("hosts.update") && permissions.has("hosts.files");
  const run = tree.current && hostAccess && sponsor && permissions.has("conversations.run");
  // A historical room row can now belong to another sponsor. Only the server
  // knows whether the original sponsor or a substitute owner is eligible.
  const cleanup = hostAccess && permissions.has("conversations.update") &&
    (tree.current ? sponsor : tree.recycle_supported === true);
  const removing = (row:Tree) => row.current && (row.removing || agent(row)?.removing);
  const status = (row: Tree) => wt(treeStatus(row) ?? "failed") + (removing(row) ? " · " + wt("removalPending") : "");
  const path = url + "/" + encodeURIComponent(tree.id);
  const result = preview?.id === tree.id && preview.version === tree.version && tree.state === "ready" && canMutate(tree)
    ? preview.result : undefined;
  const statusEvidence = result && "worktree_status" in result ? result.worktree_status : undefined;
  const diff = result && !("worktree_status" in result) ? result : undefined;
  const message = messages[tree.id] ?? "";
  const reason = tree.operation?.error_code ?? tree.error_code;
  const stale = needsHead.has(tree.id) || (reason === "stale_preview" && checkedVersions.get(tree.id) !== tree.version);
  const frozen = removing(tree) || (tree.current && detaching === tree.chat_agent_id);
  const blocked = frozen || offline || busy || loading || !!listError || !!retry || !canMutate(tree);
  // Historical group rows do not include the original sponsor. The review list checks it.
  const reviewable = tree.state === "ready" && hostAccess && (sponsor || (!tree.current && data.kind === "group"));
  const allowed = (action:Action) => {
    if (blocked) return false;
    switch (action) {
      case "retry": return run && tree.current && tree.state === "failed" &&
        (!tree.operation || tree.operation.state === "failed");
      case "commit": return run && !!diff && canCommit(tree,diff,message);
      case "stage": case "unstage": return run && diff?.supports_index === true && !diff.truncated;
      case "recycle": case "restore": return cleanup && !stale && canManageTree(tree,action);
      case "recheck": return cleanup && canManageTree(tree,action);
    }
  };
  const action = confirm?.id === tree.id && confirm.version === tree.version && allowed(confirm.action) ? confirm.action : undefined;
  const ask = (next:Action) => setConfirm({action:next,id:tree.id,version:tree.version});

  async function checkHead() {
    setError("");
    setPreview(undefined);
    setNeedsHead(old => new Set(old).add(tree.id));
    await refresh(tree.id);
  }

  async function changes(afterConflict = false) {
    if ((!afterConflict && blocked) || !hostAccess || !sponsor || tree.state !== "ready") return;
    setBusy(true);
    setPreview(undefined);
    setError("");
    try {
      const result = await api<Diff | WorktreeStatus>(path + "/diff?status_fallback=true");
      // A diff may advance the verified HEAD and version. Never combine an old
      // index token with an unrelated summary, even after a late response.
      const latest = (await refresh())?.find(t => t.id === tree.id);
      if (!latest || !canMutate(latest) || latest.state !== "ready" || latest.head_oid !== result.head_oid ||
          (!("worktree_status" in result) && !Array.isArray(result.files))) { setError(wt("failed")); return; }
      setPreview({id:tree.id,version:latest.version,result});
    } catch (e) {
      setError(errorText(e));
      if (e instanceof ApiError && e.status === 409) await refresh();
    } finally { setBusy(false); }
  }

  async function submit(next:Action, previous?:ReturnType<typeof writeRequest>, selectedPath?:string) {
    if (sending.current || (!previous && !allowed(next)) || (previous && retry?.id !== tree.id)) return;
    const version = tree.version;
    let request = previous ?? (next === "commit"
      ? writeRequest(path + "/commit",{version,head_oid:diff!.head_oid,index_token:diff!.index_token,message:message.trim()})
      : next === "retry" ? writeRequest(path + "/retry",{version})
      : next === "stage" || next === "unstage" ? undefined
      : managementRequest(path,version,next));
    sending.current = true;
    setBusy(true);
    setConfirm(undefined);
    setError("");
    try {
      if (!request) {
        if (!diff || !selectedPath || !isIndex(next)) return;
        const selection = {
          version, head_oid: diff.head_oid, index_token: diff.index_token, kind: next, path: selectedPath,
        };
        const proof = await api<{path_token:string}>(path + "/index-preview", {
          method: "POST", body: JSON.stringify(selection),
        });
        if (!proof?.path_token) throw new Error(wt("failed"));
        request = writeRequest(path + "/index",{...selection,path_token:proof.path_token});
      }
      const operation = await send<Operation>(request);
      if (!operation?.operation_id) throw new Error(wt("failed"));
      setRetry(undefined);
      setPreview(undefined);
      if (operation.state === "failed" && operation.error_code === "stale_preview" && (next === "recycle" || next === "restore"))
        await checkHead();
      else await refresh();
    } catch (e) {
      setError(errorText(e));
      if (e instanceof ApiError && e.status >= 400 && e.status < 500 && e.status !== 408) {
        setRetry(undefined);
        setPreview(undefined);
        if (e.status === 409 && (next === "commit" || isIndex(next))) await changes(true);
        else if (e.status === 409 && (next === "recycle" || next === "restore")) await checkHead();
        else await refresh();
        setError(errorText(e));
      } else if (request) setRetry({id:tree.id,action:next,request});
    } finally {
      sending.current = false;
      setBusy(false);
    }
  }
  const options = (rows:Tree[]) => rows.map(row => <option key={row.id} value={row.id}>
    {agent(row)?.name ?? row.chat_agent_id} · {row.branch} · {status(row)}
  </option>);
  return <Dialog.Root open={open} onOpenChange={value => {
    setOpen(value);
    if (value) void refresh();
    else setConfirm(undefined);
  }}>
    <Dialog.Trigger asChild>
      <Button data-worktrees type="button" variant="outline" className={button + " mt-1 text-xs"}>
        {wt("tree")} · {status(tree)}
      </Button>
    </Dialog.Trigger>
    <Dialog.Portal>
      <Dialog.Overlay className="fixed inset-0 z-50 bg-black/40"/>
      <Dialog.Content ref={panel} data-worktree-panel aria-busy={loading || busy} aria-describedby={undefined}
        className="fixed inset-y-0 right-0 z-50 flex h-dvh w-full min-w-0 flex-col gap-3 overflow-y-auto bg-background p-3 pt-[max(.75rem,env(safe-area-inset-top))] pb-[max(.75rem,env(safe-area-inset-bottom))] text-sm shadow-xl [overflow-wrap:anywhere] md:w-[min(42rem,94vw)] min-[1200px]:w-[min(56rem,70vw)]">
        <header className="flex flex-wrap items-center justify-between gap-2">
          <Dialog.Title className="font-semibold">{wt("tree")}</Dialog.Title>
          <Dialog.Close asChild><Button variant="ghost" className={button}>{commonText("common.close")}</Button></Dialog.Close>
        </header>
        <select data-worktree-selection className="order-last min-h-11 w-full shrink-0 rounded-md border bg-background px-2 md:order-none"
          aria-label={wt("tree")} disabled={busy || !!retry} value={tree.id} onChange={e => {
            setChoice(e.target.value); setPreview(undefined); setConfirm(undefined); setError("");
          }}>
          {options(current)}
          {!!history.length && <optgroup label={wt("history")}>{options(history)}</optgroup>}
        </select>
        <div className="min-h-20 flex-1 space-y-3 overflow-y-auto">
          <div data-worktree-summary className="rounded-md border p-3">
            <strong>{!tree.current && wt("history") + " · "}{status(tree)}</strong>
            <div>{agent(tree)?.name} · {commonText("agents:host")} {tree.host_id}</div>
            <bdi className="block font-mono">{tree.branch}</bdi>
            <bdi className="block font-mono">{tree.state === "removed" ? tree.operation?.head_oid ?? tree.head_oid : tree.head_oid}</bdi>
            {(tree.branch_kept ?? tree.operation?.branch_kept) && <p>{wt("kept")}</p>}
            {tree.state !== "removed" && <p>{wt("protected")}</p>}
            {offline && <p role="status">{reasonText("host_offline")}</p>}
            {tree.operation?.index_outcome && <p role="status">{wt(
              tree.operation.index_outcome === "applied"
                ? tree.operation.index_kind === "unstage" ? "unstageApplied" : "stageApplied"
                : "indexUnchanged"
            )}</p>}
            {tree.operation?.commit_oid && <bdi className="block font-mono">{tree.operation.commit_oid}</bdi>}
            {reason ? (reason !== "stale_preview" || stale) && <p role="alert">{reasonText(reason)}</p>
              : tree.operation?.state === "failed" && <p role="alert">{wt("failed")}</p>}
            {!treeStatus(tree) && <p>{reasonText("read_only")}</p>}
            {open && !loading && !listError && hostAccess && tree.state === "orphaned" &&
              tree.orphan_evidence_supported === true &&
              <OrphanDetails key={path + "/" + tree.version} path={path} />}
          </div>
          {(busy || loading) && <p role="status">{commonText("common.loading")}</p>}
          {(listError || error) && <p role="alert">{listError || error}</p>}
          {listError && <Button className={button} disabled={loading} onClick={() => void refresh()}>{retryLabel()}</Button>}
          {retry && !(tree.state === "orphaned" && tree.orphan_evidence_supported) &&
            <Button data-worktree-resend className={button} disabled={frozen || offline || busy || loading || !!listError || !treeStatus(tree) || retry.id !== tree.id ||
            (retry.action === "commit" || retry.action === "retry" || isIndex(retry.action) ? !run : !cleanup)}
            onClick={() => void submit(retry.action,retry.request)}>{retryLabel()} · {label(retry.action)}</Button>}
          {diff && hostAccess && sponsor && <Changes diff={diff}
            indexEnabled={allowed("stage")}
            onIndex={(kind,file) => void submit(kind,undefined,file)} />}
          {statusEvidence && hostAccess && sponsor && <StatusEvidence status={statusEvidence} />}
        </div>
        {diff && run && <AutoField label={wt("message")}>
          <textarea data-worktree-message className="min-h-11 w-full rounded-md border bg-background p-2"
            disabled={busy || !!retry} rows={2} value={message} onChange={e => setMessages({...messages,[tree.id]:e.target.value})}/>
        </AutoField>}
        <div className="flex max-h-[30dvh] shrink-0 flex-wrap gap-2 overflow-y-auto">
          {tree.state === "ready" && sponsor && hostAccess && <Button data-worktree-diff className={button} variant="outline" disabled={blocked} onClick={() => void changes()}>{wt("diff")}</Button>}
          {open && reviewable && <WorktreeReviewAction key={path + "/" + tree.version} workspace={workspace} id={tree.id} path={path}
            canCreate={!frozen && !offline && canMutate(tree) && permissions.has("conversations.run")} disabled={blocked} />}
          {diff && run && <Button data-worktree-commit className={button} disabled={!allowed("commit")} onClick={() => ask("commit")}>{wt("commit")}</Button>}
          {tree.current && tree.state === "failed" && run && <Button data-worktree-retry className={button} disabled={!allowed("retry")} onClick={() => void submit("retry")}>{retryLabel()}</Button>}
          {cleanup && tree.recycle_supported === true && ["ready","recycled"].includes(tree.state) && <>
            <Button data-worktree-cleanup="head" className={button} variant="outline"
              disabled={blocked || !canManageTree(tree,"head")} onClick={() => void checkHead()}>{wt("head")}</Button>
            {tree.state === "ready"
              ? <Button data-worktree-cleanup="recycle" className={button} variant="outline" disabled={!allowed("recycle")} onClick={() => ask("recycle")}>{wt("remove")}</Button>
              : <Button data-worktree-cleanup="restore" className={button} variant="outline" disabled={!allowed("restore")} onClick={() => ask("restore")}>{wt("restore")}</Button>}
          </>}
          {cleanup && ["ready","failed","recycled"].includes(tree.state) &&
            <Button data-worktree-cleanup="recheck" className={button} variant="outline" disabled={!allowed("recheck")} onClick={() => ask("recheck")}>{wt("recheck")}</Button>}
        </div>
        {action && <AlertDialog.Root open onOpenChange={value => { if (!value) setConfirm(undefined); }}>
          <AlertDialog.Portal>
            <AlertDialog.Overlay className="fixed inset-0 z-50 bg-black/40"/>
            <AlertDialog.Content className="fixed left-1/2 top-1/2 z-50 flex max-h-[88dvh] w-[min(34rem,92vw)] -translate-x-1/2 -translate-y-1/2 flex-col gap-3 overflow-y-auto rounded-lg border bg-background p-4 pb-[max(1rem,env(safe-area-inset-bottom))] [overflow-wrap:anywhere] min-[1200px]:left-auto min-[1200px]:right-8 min-[1200px]:translate-x-0">
              <AlertDialog.Title className="font-semibold">{label(action)}</AlertDialog.Title>
              <AlertDialog.Description asChild>
                <div tabIndex={0} className="min-h-16 overflow-y-auto whitespace-pre-wrap text-sm focus-visible:outline-2 focus-visible:outline-ring">
                  {action === "recycle" && <p>{wt("recycleHint")}</p>}
                  <p>{commonText("agents:host")} <bdi>{tree.host_id}</bdi> · {wt("tree")} <bdi>{tree.id}</bdi></p>
                  <p>{commonText("common.version")} <bdi>{tree.version}</bdi></p>
                  <bdi className="block">{tree.branch}</bdi>
                  <bdi className="block font-mono">{tree.head_oid}</bdi>
                  {action === "commit" && <>
                    <p>{message.trim()}</p>
                    {diff?.files.filter(file => file.kind === "staged").map(file => <bdi key={file.path} className="block font-mono">{file.path}</bdi>)}
                  </>}
                </div>
              </AlertDialog.Description>
              <div className="flex flex-wrap justify-end gap-2">
                <AlertDialog.Cancel asChild><Button variant="outline" className={button}>{commonText("common.cancel")}</Button></AlertDialog.Cancel>
                <Button data-worktree-confirm className={button} disabled={!allowed(action)} onClick={() => void submit(action)}>{commonText("common.confirm")}</Button>
              </div>
            </AlertDialog.Content>
          </AlertDialog.Portal>
        </AlertDialog.Root>}
      </Dialog.Content>
    </Dialog.Portal>
  </Dialog.Root>;
}

function OrphanDetails({path}: {path:string}) {
  const [evidence, setEvidence] = useState<OrphanEvidence>();
  const [pending, setPending] = useState(true);
  useEffect(() => {
    const controller = new AbortController();
    void api<OrphanEvidence>(path + "/orphan-evidence", {signal:controller.signal})
      .then(result => { if (!controller.signal.aborted) setEvidence(result); })
      .catch(() => { if (!controller.signal.aborted) setEvidence(undefined); })
      .finally(() => { if (!controller.signal.aborted) setPending(false); });
    return () => controller.abort();
  }, [path]);
  if (pending) return <p role="status">{commonText("common.loading")}</p>;
  return evidence && <div data-worktree-orphan-evidence role="status">
    {orphanEvidenceText(evidence).map((line, index) => <p key={index}>{line}</p>)}
  </div>;
}

function Changes({diff,indexEnabled,onIndex}: {
  diff:Diff; indexEnabled:boolean; onIndex:(kind:IndexAction,path:string)=>void;
}) {
  return <section data-worktree-files className="min-w-0 space-y-2">
    <h3>{wt("diff")} · {diff.files.length}</h3>
    {(diff.truncated || diff.files.length > 200) &&
      <p role="alert">{wt(diff.staged_complete === true ? "partialChangeList" : "truncated")}</p>}
    {kinds.map(kind => {
      const files = diff.files.filter(file => file.kind === kind);
      return files.length > 0 && <div key={kind}>
        <h4 className="font-semibold">{wt(kind)} · {files.length}</h4>
        {files.map(file => <div key={file.path} className="border-b py-2">
          <bdi className="block whitespace-pre-wrap break-all font-mono">{file.path}</bdi>
          {indexEnabled && kind !== "cumulative" && <Button
            data-worktree-index={kind === "staged" ? "unstage" : "stage"}
            variant="outline" className={button}
            onClick={() => onIndex(kind === "staged" ? "unstage" : "stage",file.path)}>
            {wt(kind === "staged" ? "unstage" : "stage")}
          </Button>}
          {file.omitted === "file_limit" || file.omitted === "response_limit"
            ? <p>{wt(file.omitted === "file_limit" ? "patchFileLimit" : "patchResponseLimit")}
              {file.size_bytes !== undefined && <> · <bdi>{file.size_bytes.toLocaleString()} B</bdi></>}
            </p>
            : file.binary ? commonText("collaboration:okr.binary") : kind !== "untracked" && file.patch &&
            <pre tabIndex={0} className="max-w-full overflow-x-auto rounded-md bg-muted p-2 text-xs">{file.patch}</pre>}
        </div>)}
      </div>;
    })}
  </section>;
}

function StatusEvidence({ status }: { status: WorktreeStatus["worktree_status"] }) {
  return <section data-worktree-status className="min-w-0 space-y-2">
    <h3>{wt("statusFallback")}</h3>
    {worktreeStatusKinds.map(kind => {
      const group = status[kind];
      return <div key={kind} data-worktree-status-kind={kind}>
        <h4 className="font-semibold">
          {wt(kind)} · {group.state === "unknown" ? wt("statusUnknown") : group.paths.length}
        </h4>
        {group.state === "truncated" && <p>{wt("truncated")}</p>}
        {group.state !== "unknown" && group.paths.map(path =>
          <bdi key={path} className="block whitespace-pre-wrap break-all font-mono">{path}</bdi>)}
      </div>;
    })}
  </section>;
}
