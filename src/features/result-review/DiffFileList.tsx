import { useMemo, useState } from "react";
import { Input } from "../../shared/ui/input";
import { rt, type DiffFile } from "./api";
import { countChangedLines } from "./unified-patch";

const statusLabel: Record<string, string> = {
  added: "diffFileAdded",
  modified: "diffFileModified",
  deleted: "diffFileDeleted",
};

export function DiffFileList({ files, selectedPath, commentCounts, onSelect }: {
  files: readonly DiffFile[];
  selectedPath: string;
  commentCounts: ReadonlyMap<string, number>;
  onSelect: (path: string) => void;
}) {
  const [search, setSearch] = useState("");
  const summaries = useMemo(() => files.map(file => ({
    file,
    searchable: file.path.toLowerCase(),
    lines: file.patch != null ? countChangedLines(file.patch) : null,
  })), [files]);
  const canSearch = summaries.length > 10;
  const query = canSearch ? search.trim().toLowerCase() : "";
  const matches = query ? summaries.filter(item => item.searchable.includes(query)) : summaries;

  return <div className="flex min-h-0 min-w-0 flex-col gap-2" data-review-diff-files>
    {canSearch && <Input type="search" value={search} onChange={event => setSearch(event.target.value)}
      data-review-diff-search aria-label={rt("diffSearchFiles")} placeholder={rt("diffSearchFiles")}
      className="shrink-0 pointer-coarse:min-h-11" />}
    {matches.length ? <ul aria-label={rt("diffFiles")} className="min-h-0 overflow-y-auto overscroll-contain">
      {matches.map(({ file, lines }) => <li key={file.path}>
        <button type="button" aria-current={selectedPath === file.path ? "true" : undefined}
          data-review-diff-file={file.path} onClick={() => onSelect(file.path)}
          className="flex min-h-11 w-full min-w-0 flex-col justify-center rounded-md px-2 py-1.5 text-start hover:bg-accent/50 focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring aria-current:bg-accent">
          <span className="max-w-full text-sm font-medium [overflow-wrap:anywhere]">{file.path}</span>
          <span className="flex flex-wrap gap-x-2 text-xs text-muted-foreground">
            {Object.hasOwn(statusLabel, file.status) && <span>{rt(statusLabel[file.status]!)}</span>}
            {lines !== null && <span>{rt("diffChangedLines", { count: lines })}</span>}
            {!!commentCounts.get(file.path) && <span>{rt("diffFileComments", { count: commentCounts.get(file.path) })}</span>}
          </span>
        </button>
      </li>)}
    </ul> : <p role="status" className="px-2 py-1 text-sm text-muted-foreground">{rt(query ? "diffNoMatchingFiles" : "diffNoFiles")}</p>}
  </div>;
}
