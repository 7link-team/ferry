import { Check, GitBranch, Workflow } from "lucide-react";
import { workflowText as t } from "../../shared/i18n/i18n";

export type WorkflowKind = "actions" | "nodes";

/** The type is selected before the editor exists, never while changing a draft. */
export function WorkflowKindChoice({ value, allowed, choose }: {
  value: WorkflowKind;
  allowed: (kind: WorkflowKind) => boolean;
  choose: (kind: WorkflowKind) => void;
}) {
  return <div className="grid gap-2 sm:grid-cols-2" role="group" aria-label={t("workflowKind")}>
    {(["actions", "nodes"] as const).map(kind => {
      const Icon = kind === "actions" ? GitBranch : Workflow;
      return <button key={kind} type="button" aria-pressed={kind === value} aria-label={t(`kind.${kind}`)} disabled={!allowed(kind)}
        className={`flex min-h-16 items-center gap-3 rounded-lg border px-4 py-3 text-start disabled:opacity-50 ${kind === value ? "bg-background ring-1 ring-primary" : "bg-background/70 hover:border-foreground/30"}`}
        onClick={() => choose(kind)}>
        <Icon aria-hidden="true" className="size-5 shrink-0" />
        <span className="min-w-0 flex-1"><span className="block text-sm font-semibold">{t(`kind.${kind}`)}</span><span className="block text-xs leading-5 text-muted-foreground">{t(`kindHelp.${kind}`)}</span></span>
        {kind === value && <Check aria-hidden="true" className="size-4 shrink-0" />}
      </button>;
    })}
  </div>;
}
