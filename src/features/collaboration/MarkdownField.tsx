import { lazy, Suspense } from "react";
import { RichText } from "./RichText";
import type { RichTextEditorProps } from "./RichTextEditor";
import { ct } from "./types";

const RichTextEditor = lazy(() => import("./RichTextEditor"));

/**
 * A Markdown field: the rich text editor while editing (loaded on first
 * use), rendered Markdown when read-only.
 */
export function MarkdownField({ readOnly, docHref, ...props }: RichTextEditorProps & { readOnly: boolean; docHref?: ((id: string) => string) | undefined }) {
  if (readOnly) return props.value.trim()
    ? <div className="rounded-md border px-3 py-2 text-sm"><RichText docHref={docHref}>{props.value}</RichText></div>
    : <p className="text-sm text-muted-foreground">{ct("editor.empty")}</p>;
  return <Suspense fallback={<div className="min-h-40 animate-pulse rounded-md border bg-muted/40 motion-reduce:animate-none" />}><RichTextEditor {...props} /></Suspense>;
}
