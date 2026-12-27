import { useEffect, useId, useLayoutEffect, useRef, useState } from "react";
import { api, ApiError, errorText } from "../../shared/api/api";
import { base } from "../../shared/api/resource";
import { AutoField } from "../../shared/forms/auto-form";
import { commonText } from "../../shared/i18n/i18n";
import { Button } from "../../shared/ui/button";
import { Input } from "../../shared/ui/input";
import { useRoster } from "./RosterFields";
import { commitAge, creation, probeInput, reasonText, refSearchPath, send, writeRequest, wt, type Draft, type Preview } from "./worktrees";

interface Props {
  workspace: string;
  draft: Draft;
  readOnly: boolean;
  onValidityChange: (blocked: boolean) => void;
  onCreated: (id: string) => void;
}

export function WorktreeField(props: Props) {
  const [enabled, setEnabled] = useState(false);
  const [hidden, setHidden] = useState(false);
  const [locked, setLocked] = useState(false);
  const { draft } = props;
  const ids = draft.kind === "group" ? draft.agent_ids : [draft.agent_id];
  if (hidden) return null;
  return <div className="min-w-0 space-y-2 text-sm [overflow-wrap:anywhere]">
    <label className="flex min-h-11 items-center gap-2">
      <input type="checkbox" role="switch" data-worktree-switch checked={enabled}
        disabled={locked || props.readOnly || (!enabled && (!!draft.native_session_id || !ids?.length || !ids[0] || ids.length > 8))}
        onChange={event => setEnabled(event.target.checked)} />
      {wt("tree")}
    </label>
    {enabled && <ProbeFields {...props} lock={setLocked} unavailable={() => setHidden(true)} />}
  </div>;
}

function ProbeFields({ workspace, draft, onCreated, onValidityChange, readOnly, lock, unavailable }: Props & {
  lock: (value: boolean) => void;
  unavailable: () => void;
}) {
  const endpoint = base(workspace, "conversations") + "/worktrees";
  const field = useRef<HTMLDivElement>(null);
  const listId = useId();
  const hosts = useRoster(workspace, "hosts", { connection:"runner" });
  const agents = useRoster(workspace, "ai-agents", { for_use:"true" });
  const [host, setHost] = useState("");
  const [cwd, setCwd] = useState("");
  const [ref, setRef] = useState("HEAD");
  const [revision, refresh] = useState(0);
  const [result, setResult] = useState<{ key: string; preview?: Preview; error?: string }>();
  const [basePreview, setBasePreview] = useState<{ key: string; preview: Preview }>();
  const [failure, setFailure] = useState("");
  const [saving, setSaving] = useState(false);
  const [retry, setRetry] = useState<ReturnType<typeof writeRequest>>();
  const pending = useRef(false);
  const input = probeInput(draft, host, cwd, ref);
  const searchInput = probeInput(draft, host, cwd, "HEAD");
  const runner = hosts.rows?.find(row => row.id === host);
  const invalid = !searchInput || !runner || searchInput.agent_ids.some(id => {
    const agent = agents.rows?.find(row => row.id === id);
    return !agent?.runtime || agent.runtime === "api" || (agent.host_id && agent.host_id !== "0" && agent.host_id !== host);
  });
  const problem = hosts.error || agents.error || (!hosts.rows || !agents.rows ? commonText("common.loading")
    : runner?.state === "offline" ? reasonText("host_offline")
    : !hosts.rows.length || (host && cwd && invalid) ? wt("unsupported") : "");
  const searchBody = !problem && !invalid ? JSON.stringify(searchInput) : "";
  const baseKey = JSON.stringify([workspace, draft.kind, searchBody]);
  const body = searchBody && input ? JSON.stringify(input) : "";
  const key = JSON.stringify([revision, draft.kind, body]);
  const current = result?.key === key ? result : undefined;
  const cachedBase = searchBody && basePreview?.key === baseKey ? basePreview.preview : undefined;
  const fields = input && current?.preview && creation(draft, input, current.preview);
  const blocked = !fields || saving || !!retry || readOnly;

  useEffect(() => {
    setResult(undefined);
    if (!body) return;
    const controller = new AbortController();
    const timer = setTimeout(async () => {
      try {
        const response = await api<Preview | { supported:false; reason:string }>(endpoint + "/probe",
          { method:"POST", body, signal:controller.signal });
        if (controller.signal.aborted) return;
        if (response.supported === true) {
          setResult({ key, preview:response });
          if (response.base_info) setBasePreview({ key:baseKey, preview:response });
          else setBasePreview(undefined);
        } else setResult({ key, error:reasonText(response.reason) });
      } catch (e) {
        if (controller.signal.aborted) return;
        if (e instanceof ApiError && e.status === 404) unavailable();
        else setResult({ key, error:errorText(e) });
      }
    }, 300);
    return () => { clearTimeout(timer); controller.abort(); };
  }, [body, key, baseKey, endpoint]); // eslint-disable-line react-hooks/exhaustive-deps

  async function submit(request: ReturnType<typeof writeRequest>) {
    if (pending.current) return;
    pending.current = true;
    setSaving(true);
    lock(true);
    setFailure("");
    try {
      const created = await send<{id:string}>(request);
      if (!created?.id) throw new Error(wt("failed"));
      if (field.current) onCreated(created.id);
    } catch (e) {
      if (!field.current) return;
      if (e instanceof ApiError && e.status === 404) { unavailable(); return; }
      setFailure(errorText(e));
      if (e instanceof ApiError && e.status >= 400 && e.status < 500 && e.status !== 408) {
        setRetry(undefined);
        lock(false);
        if (e.status === 409) refresh(n => n + 1);
      } else setRetry(request);
    } finally {
      pending.current = false;
      setSaving(false);
    }
  }

  useLayoutEffect(() => {
    onValidityChange(blocked);
    return () => onValidityChange(false);
  }, [blocked, onValidityChange]);
  // ResourceForm posts its entire draft to a fixed endpoint. Keep all worktree
  // fields local and intercept only this form while the switch is checked.
  useLayoutEffect(() => {
    const form = field.current?.closest("form");
    function handle(event: SubmitEvent) {
      event.preventDefault();
      event.stopPropagation();
      if (!blocked && fields) void submit(writeRequest(endpoint, fields));
    }
    form?.addEventListener("submit", handle);
    return () => form?.removeEventListener("submit", handle);
  });

  return <div ref={field} className="grid min-w-0 gap-3 md:grid-cols-2">
    <AutoField label={commonText("agents:host")}>
      <select data-worktree-host className="min-h-11 w-full min-w-0 rounded-md border bg-background px-2"
        disabled={saving || !!retry} value={host} onChange={e => setHost(e.target.value)}>
        <option value="">—</option>
        {hosts.rows?.map(row => <option key={row.id} value={row.id}>{row.name}</option>)}
      </select>
    </AutoField>
    <AutoField label={commonText("conversations:directory")}>
      <Input data-worktree-cwd autoComplete="off" className="min-h-11" disabled={saving || !!retry} value={cwd} onChange={e => setCwd(e.target.value)} />
    </AutoField>
    <div className="min-w-0 space-y-2 md:col-span-2">
      <AutoField label={wt("ref")}>
        <Input data-worktree-ref className="min-h-11" list={cachedBase ? undefined : listId} disabled={saving || !!retry} value={ref} onChange={e => setRef(e.target.value)} />
      </AutoField>
      {!cachedBase && <datalist id={listId}>{current?.preview?.refs.map(item => <option key={item.name} value={item.name}>{item.oid}</option>)}</datalist>}
      {cachedBase?.base_info && <RefChoices key={baseKey} endpoint={endpoint + "/probe"} body={searchBody}
        preview={cachedBase} selected={ref} onSelect={setRef} disabled={saving || !!retry || readOnly} />}
      {current?.preview && <div data-worktree-preview className="rounded-md border bg-muted p-2 font-mono">
        <bdi>{current.preview.relative_dir || "."}</bdi><br/><bdi>{current.preview.head_oid}</bdi>
        {current.preview.base_info?.commit_time !== undefined && <p className="font-sans">
          {wt("startCommitAge", {age:commitAge(current.preview.base_info.commit_time)})}
        </p>}
        {current.preview.base_info?.behind_default !== undefined && <p className="font-sans">
          {wt(current.preview.base_info.behind_default ? "behindDefault" : "caughtUpDefault",
            {ref:current.preview.base_info.default_ref})}
        </p>}
      </div>}
      <p role="status">{problem || (searchBody && !input ? wt("unsupported") : "") || current?.error ||
        (body && !current || saving ? commonText("common.loading") : current?.preview && !fields ? wt("failed") : "")}</p>
      {failure && <p role="alert">{failure}</p>}
      {(retry || current?.error) && <Button data-worktree-resend type="button" className="min-h-11" disabled={saving}
        onClick={() => retry ? void submit(retry) : refresh(n => n + 1)}>{commonText("common.retry")}</Button>}
    </div>
  </div>;
}

function RefChoices({ endpoint, body, preview, selected, onSelect, disabled }: {
  endpoint: string;
  body: string;
  preview: Preview;
  selected: string;
  onSelect: (name: string) => void;
  disabled: boolean;
}) {
  const [query, setQuery] = useState("");
  const [answer, setAnswer] = useState<{ path: string; preview?: Preview; error?: string }>();
  const resultsId = useId();
  const path = query ? refSearchPath(endpoint, query) : null;
  const current = path && answer?.path === path ? answer : undefined;
  const results = query ? current?.preview : preview;
  const choices = results?.refs ?? [];

  useEffect(() => {
    if (!path) return;
    const controller = new AbortController();
    const timer = setTimeout(async () => {
      try {
        const response = await api<Preview | { supported:false; reason:string }>(path,
          { method:"POST", body, signal:controller.signal });
        if (!controller.signal.aborted) setAnswer(response.supported && response.base_info
          ? { path, preview:response }
          : { path, error:response.supported ? wt("unsupported") : reasonText(response.reason) });
      } catch (e) {
        if (!controller.signal.aborted) setAnswer({ path, error:errorText(e) });
      }
    }, 300);
    return () => { clearTimeout(timer); controller.abort(); };
  }, [path, body]);

  const { default_ref, current_ref } = preview.base_info!;
  const choiceClass = "h-auto min-h-11 min-w-11 max-w-full justify-start whitespace-normal text-start [overflow-wrap:anywhere]";
  const status = query && !path ? wt("refSearchInvalid") : current?.error ||
    (query && !results ? commonText("common.loading") :
      results?.base_info?.refs_truncated ? wt("refSearchTruncated") :
        query ? choices.length ? wt("refSearchResults", {count:choices.length}) : wt("refSearchEmpty") : "");
  return <div className="min-w-0 space-y-2">
    <div className="flex min-w-0 flex-wrap gap-2">
      {default_ref && <Button data-worktree-default type="button" variant="outline" className={choiceClass}
        aria-pressed={selected === default_ref} disabled={disabled} onClick={() => onSelect(default_ref)}>
        {wt("defaultBase", {ref:default_ref})}
      </Button>}
      {current_ref && <Button data-worktree-current type="button" variant="outline" className={choiceClass}
        aria-pressed={selected === current_ref} disabled={disabled} onClick={() => onSelect(current_ref)}>
        {wt("currentBase", {ref:current_ref})}
      </Button>}
    </div>
    <AutoField label={wt("refSearch")}>
      <Input data-worktree-ref-search autoComplete="off" aria-controls={resultsId} className="min-h-11"
        disabled={disabled} value={query} onChange={e => { setAnswer(undefined); setQuery(e.target.value); }}
        onKeyDown={e => { if (e.key === "Enter" && !e.nativeEvent.isComposing) e.preventDefault(); }} />
    </AutoField>
    <div data-worktree-ref-results id={resultsId}>
      <p role="status">{status}</p>
      {!!choices.length && <ul aria-label={wt("refSearch")} className="max-h-48 space-y-1 overflow-y-auto p-1">
        {choices.map(item => <li key={item.name}>
          <Button data-worktree-ref-choice type="button" variant="ghost" className={choiceClass + " w-full"}
            aria-pressed={item.name === selected} disabled={disabled} onClick={() => onSelect(item.name)}>
            <bdi className="min-w-0">{item.name}</bdi>
          </Button>
        </li>)}
      </ul>}
    </div>
  </div>;
}
