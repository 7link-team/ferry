import { Bot, FlaskConical, Sparkles } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { toast } from "sonner";
import { errorText } from "../../shared/api/api";
import { Button } from "../../shared/ui/button";
import { InlineAlert } from "../../shared/ui/inline-alert";
import { AgentWritingPopover } from "./AgentWritingPopover";
import { AssigneePicker } from "./AssigneePicker";
import { collaborationApi } from "./api";
import { progressOf, testingApi, type TestCase, type TestCaseInput } from "./testing-api";
import { caseValid, ProgressBar, ResultBadge, tt } from "./TestingView";
import type { Assignee, WorkItem } from "./types";

/**
 * A requirement's test coverage: its cases with their latest results, and
 * drafting more, from its acceptance criteria or by an Agent.
 */
export function RequirementTests({ workspace, item, permissions, openItem }: {
  workspace: string;
  item: WorkItem;
  permissions: Set<string>;
  openItem?: ((id: string) => void) | undefined;
}) {
  const canCreate = permissions.has("collaboration.create");
  const canRun = canCreate && permissions.has("conversations.run");
  const [cases, setCases] = useState<TestCase[] | null>(null);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [drafts, setDrafts] = useState<{ value: Required<TestCaseInput>; keep: boolean }[] | null>(null);
  const [agents, setAgents] = useState<Assignee[]>([]);
  const [agent, setAgent] = useState("");
  const [agentError, setAgentError] = useState("");
  const load = useCallback(async () => {
    try { setCases((await testingApi.cases(workspace, { requirement_id: item.id })).items ?? []); }
    catch (failure) { setError(errorText(failure)); }
  }, [workspace, item.id]);
  useEffect(() => { void load(); }, [load]);
  useEffect(() => {
    if (!canRun) return;
    let live = true;
    collaborationApi.assignees(workspace).then(result => { if (live) setAgents((result.items ?? []).filter(a => a.kind === "agent")); }).catch(() => {});
    return () => { live = false; };
  }, [workspace, canRun]);

  const draft = async () => {
    setBusy(true); setError("");
    try { setDrafts((await testingApi.draft(workspace, item.id)).items.map(value => ({ value, keep: true }))); }
    catch (failure) { setError(errorText(failure)); }
    finally { setBusy(false); }
  };
  const saveDrafts = async () => {
    if (!drafts) return;
    setBusy(true); setError("");
    try {
      const chosen = drafts.filter(d => d.keep).map(d => d.value);
      for (const value of chosen) await testingApi.createCase(workspace, value);
      toast.success(tt("draftSaved", { count: chosen.length }));
      setDrafts(null);
      await load();
    } catch (failure) { setError(errorText(failure)); }
    finally { setBusy(false); }
  };
  const handOver = async () => {
    const id = agent.split(":")[1];
    if (!id) return;
    setBusy(true); setAgentError("");
    try {
      await testingApi.byAgent(workspace, item.id, id);
      toast.success(tt("agentStarted", { name: agents.find(a => a.id === id)?.name ?? "" }));
      setAgent("");
    } catch (failure) { setAgentError(errorText(failure)); }
    finally { setBusy(false); }
  };

  const list = cases ?? [];
  return <section className="mt-6" aria-label={tt("coverage")} data-requirement-tests>
    <div className="mb-2 flex min-w-0 flex-wrap items-center gap-2">
      <h2 className="mr-auto flex items-center gap-1.5 text-sm font-semibold"><FlaskConical className="size-3.5" />{tt("coverage")}</h2>
      {canCreate && <Button type="button" variant="outline" size="sm" className="min-h-11 md:min-h-8" disabled={busy} data-draft-cases onClick={() => void draft()}><Sparkles className="size-3.5" />{tt("draftCases")}</Button>}
      {canRun && !!agents.length && <AgentWritingPopover label={tt("byAgent")}>
        <div className="min-w-0">
          <AssigneePicker id={`cases-agent-${item.id}`} label={tt("agentPick")} placeholder={tt("agentPick")} value={agent} options={agents} onChange={setAgent} />
        </div>
        <Button type="button" variant="outline" size="sm" className="min-h-11 sm:min-h-9" disabled={busy || !agent} onClick={() => void handOver()}><Bot className="size-4" />{tt("byAgent")}</Button>
        {agentError && <InlineAlert>{agentError}</InlineAlert>}
      </AgentWritingPopover>}
    </div>
    {error && <InlineAlert className="mb-2" onDismiss={() => setError("")}>{error}</InlineAlert>}
    {cases && (list.length ? <div className="mb-2"><ProgressBar progress={progressOf(list)} /></div> : <p className="text-sm text-muted-foreground">{tt("noCoverage")}</p>)}
    {!!list.length && <ul className="flex min-w-0 flex-col divide-y rounded-md border">
      {list.map(c => <li key={c.id} data-coverage-case={c.id} className="flex min-h-11 min-w-0 flex-wrap items-center gap-2 px-3 py-1.5 text-sm sm:min-h-9">
        <ResultBadge result={c.latest?.result} />
        <span className="min-w-0 flex-1 truncate" title={c.title}>{c.title}</span>
        {c.latest && <span className="shrink-0 text-xs text-muted-foreground">{c.latest.plan_name}</span>}
        {c.latest && c.latest.defect_id !== "0" && openItem && <button type="button" className="shrink-0 text-xs text-destructive hover:underline" onClick={() => openItem(c.latest!.defect_id)}>{tt("defect.open")}</button>}
      </li>)}
    </ul>}
    {drafts && <div className="mt-2 flex min-w-0 flex-col gap-2 rounded-md border p-3" data-case-drafts>
      <p className="text-xs text-muted-foreground">{tt("draftHelp")}</p>
      <ul className="flex min-w-0 flex-col gap-1">
        {drafts.map((d, i) => <li key={i}>
          <label className="flex min-h-11 min-w-0 items-start gap-2 text-sm sm:min-h-8">
            <input type="checkbox" className="mt-1 size-4 shrink-0" checked={d.keep} disabled={!caseValid(d.value)} onChange={event => setDrafts(drafts.map((x, j) => j === i ? { ...x, keep: event.target.checked } : x))} />
            <span className="min-w-0 break-words">{d.value.title}{d.value.steps[0]?.expected && d.value.steps[0].expected !== d.value.title && <span className="text-muted-foreground"> → {d.value.steps[0].expected}</span>}</span>
          </label>
        </li>)}
      </ul>
      <div className="flex flex-wrap justify-end gap-2">
        <Button type="button" variant="ghost" size="sm" className="min-h-11 sm:min-h-8" disabled={busy} onClick={() => setDrafts(null)}>{tt("discard")}</Button>
        <Button type="button" size="sm" className="min-h-11 sm:min-h-8" data-save-drafts disabled={busy || !drafts.some(d => d.keep && caseValid(d.value))} onClick={() => void saveDrafts()}>{tt("saveDrafts", { count: drafts.filter(d => d.keep).length })}</Button>
      </div>
    </div>}
  </section>;
}
