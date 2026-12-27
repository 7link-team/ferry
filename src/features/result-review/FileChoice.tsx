import { useEffect, useState } from "react";
import { localizedFetch } from "../../shared/api/api";
import { formatDate } from "../../shared/timezone";
import { Button } from "../../shared/ui/button";
import { LoadingSkeleton } from "../../shared/ui/loading-skeleton";
import { rt, type RevisionResult } from "./api";
import { touch } from "./parts";

type Candidate = NonNullable<RevisionResult["candidates"]>[number];
/** Enough to tell two versions apart without freezing the page. */
const SHOWN = 100_000;

function Content({ url }: { url: string }) {
  const [text, setText] = useState<string | null>(null);
  const [failed, setFailed] = useState(false);
  useEffect(() => {
    const abort = new AbortController();
    void localizedFetch(url, { signal: abort.signal })
      .then(async response => { if (!response.ok) throw new Error(String(response.status)); setText(await response.text()); })
      .catch(() => { if (!abort.signal.aborted) setFailed(true); });
    return () => abort.abort();
  }, [url]);
  if (failed) return <p role="alert" className="text-sm text-destructive">{rt("contentFailed")}</p>;
  if (text === null) return <LoadingSkeleton />;
  return <pre tabIndex={0} data-review-candidate-content className="max-h-64 overflow-auto whitespace-pre-wrap rounded-md border bg-muted/40 p-2 text-xs [overflow-wrap:anywhere]">
    {text.slice(0, SHOWN)}{text.length > SHOWN && "\n…"}</pre>;
}

/** Several files have the same name: read them before one is chosen. */
export function FileChoice({ files, folder, timezone, busy, onChoose }: {
  files: Candidate[];
  /** The address of the conversation's files. */
  folder: string;
  timezone: string | null;
  busy: boolean;
  onChoose: (id: string) => void;
}) {
  const [open, setOpen] = useState("");
  return <ul className="dialog-body flex flex-col gap-3">{files.map(file => <li key={file.id} className="flex flex-col gap-2 rounded-md border p-3">
    <p className="flex flex-wrap items-baseline justify-between gap-x-3 text-sm">
      <span className="min-w-0 font-medium [overflow-wrap:anywhere]">{file.name}</span>
      <span className="text-xs text-muted-foreground">{formatDate(file.created_at, timezone)}</span>
    </p>
    {open === file.id && <Content url={`${folder}/${encodeURIComponent(file.id)}`} />}
    <div className="flex flex-wrap gap-2">
      <Button className={touch} disabled={busy} data-review-choose={file.id} onClick={() => onChoose(file.id)}>{rt("useFile")}</Button>
      <Button variant="outline" className={touch} aria-expanded={open === file.id} data-review-look={file.id}
        onClick={() => setOpen(open === file.id ? "" : file.id)}>{rt("viewContent")}</Button>
    </div>
  </li>)}</ul>;
}
