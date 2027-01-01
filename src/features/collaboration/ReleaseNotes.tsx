import { Bot, FileText } from "lucide-react";
import { useEffect, useState } from "react";
import { toast } from "sonner";
import { errorText } from "../../shared/api/api";
import { InlineAlert } from "../../shared/ui/inline-alert";
import { Button } from "../../shared/ui/button";
import { AgentWritingPopover } from "./AgentWritingPopover";
import { AssigneePicker } from "./AssigneePicker";
import { collaborationApi } from "./api";
import { MarkdownField } from "./MarkdownField";
import { ct, type Assignee } from "./types";

export const RELEASE_NOTES_LIMIT = 50_000;

/**
 * A milestone's release notes: a draft generated from its finished work, kept
 * editable, or handed to an Agent that writes them and saves them back here.
 */
export function ReleaseNotes({ workspace, milestone, value, editable, canRun, onChange, onError }: {
  workspace: string;
  milestone: string;
  value: string;
  editable: boolean;
  /** May hand the writing to an Agent (create work, run conversations). */
  canRun: boolean;
  onChange: (value: string) => void;
  onError: (message: string) => void;
}) {
  const [busy, setBusy] = useState(false);
  // Replacing written notes takes a second click.
  const [armed, setArmed] = useState(false);
  const [agents, setAgents] = useState<Assignee[]>([]);
  const [agent, setAgent] = useState("");
  const [agentError, setAgentError] = useState("");
  useEffect(() => {
    if (!editable || !canRun) return;
    let live = true;
    collaborationApi.assignees(workspace).then(result => { if (live) setAgents(result.items.filter(a => a.kind === "agent")); }).catch(() => {});
    return () => { live = false; };
  }, [workspace, editable, canRun]);

  const generate = async () => {
    if (value.trim() && !armed) { setArmed(true); return; }
    setBusy(true); setArmed(false);
    try { onChange((await collaborationApi.releaseDraft(workspace, milestone)).markdown); }
    catch (failure) { onError(errorText(failure)); }
    finally { setBusy(false); }
  };
  const handOver = async () => {
    const id = agent.split(":")[1];
    if (!id) return;
    setBusy(true); setAgentError("");
    try {
      await collaborationApi.releaseByAgent(workspace, milestone, id);
      toast.success(ct("plan.releaseAgentStarted", { name: agents.find(a => a.id === id)?.name ?? "" }));
      setAgent("");
    } catch (failure) { setAgentError(errorText(failure)); }
    finally { setBusy(false); }
  };

  return <section className="space-y-2 sm:col-span-2" aria-label={ct("plan.releaseNotes")} data-release-notes>
    <div className="flex flex-wrap items-center gap-2">
      <label htmlFor="plan-release-notes" className="mr-auto text-sm font-medium">{ct("plan.releaseNotes")}</label>
      {editable && <Button type="button" variant="outline" size="sm" className="min-h-11 sm:min-h-8" disabled={busy} onClick={() => void generate()} data-release-draft>
        <FileText className="size-4" />{armed ? ct("plan.releaseReplace") : ct("plan.releaseDraft")}
      </Button>}
      {editable && canRun && !!agents.length && <AgentWritingPopover label={ct("plan.releaseAgent")}>
        <div className="min-w-0">
          <AssigneePicker id="plan-release-agent" label={ct("plan.releaseAgentPick")} placeholder={ct("plan.releaseAgentPick")} value={agent} options={agents} onChange={setAgent} />
        </div>
        <Button type="button" variant="outline" size="sm" className="min-h-11 sm:min-h-9" disabled={busy || !agent} onClick={() => void handOver()}>
          <Bot className="size-4" />{ct("plan.releaseAgent")}
        </Button>
        {agentError && <InlineAlert>{agentError}</InlineAlert>}
      </AgentWritingPopover>}
    </div>
    <p className="text-xs text-muted-foreground">{ct("plan.releaseHelp")}</p>
    <MarkdownField id="plan-release-notes" workspace={workspace} label={ct("plan.releaseNotes")} value={value} readOnly={!editable} maxLength={RELEASE_NOTES_LIMIT} minHeight="min-h-32" onChange={next => { setArmed(false); onChange(next); }} />
  </section>;
}
