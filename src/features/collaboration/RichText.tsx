import { Children, createContext, useContext, type ReactNode } from "react";
import ReactMarkdown, { defaultUrlTransform, type Components } from "react-markdown";
import remarkGfm from "remark-gfm";
import { BookOpen, Paperclip } from "lucide-react";
import { docIdOf, fileDownloadHref, isFileLink, isVideoLink } from "./knowledge-api";
import { sourceLinePlugins } from "../result-review/source-lines";

/** Where a `doc:{id}` link goes; without it the link only shows its title. */
const DocHref = createContext<((id: string) => string) | undefined>(undefined);

const text = (children: ReactNode) => Children.toArray(children).filter(v => typeof v === "string").join("");

function Link({ href, children }: { href?: string | undefined; children?: ReactNode }) {
  const docHref = useContext(DocHref);
  const doc = docIdOf(href);
  if (doc) {
    const inner = <><BookOpen className="mr-0.5 inline size-3.5 align-[-2px]" />{children}</>;
    return docHref ? <a href={docHref(doc)} data-doc-link={doc}>{inner}</a> : <span data-doc-link={doc}>{inner}</span>;
  }
  const name = text(children);
  if (isVideoLink(href, name)) return <video controls preload="metadata" src={href} aria-label={name} className="my-2 block max-h-96 max-w-full rounded-md border bg-black" />;
  if (isFileLink(href)) return <a href={fileDownloadHref(href!)} download={name} data-file-link className="inline-flex items-center gap-1 rounded border bg-muted/50 px-1.5 no-underline hover:bg-accent"><Paperclip className="size-3.5" />{children}</a>;
  return <a href={href} target="_blank" rel="noopener noreferrer">{children}</a>;
}

const components: Components = {
  a: Link,
  img: ({ src, alt }) => typeof src === "string" && src ? <img src={src} alt={alt ?? ""} loading="lazy" className="my-2 max-h-[32rem] max-w-full rounded-md border" /> : null,
};

/** Keeps `doc:` links; everything else goes through the default safe list. */
export const richUrl = (url: string) => docIdOf(url) ? url : defaultUrlTransform(url);

/**
 * A description or document as people read it: Markdown with images,
 * playable videos, downloadable attachments and links to documents.
 * `sourceLines` marks each block with its source lines, for reviews.
 */
export function RichText({ children, docHref, className = "", sourceLines = false }: { children: string; docHref?: ((id: string) => string) | undefined; className?: string; sourceLines?: boolean }) {
  return <DocHref.Provider value={docHref}>
    <div className={`conversation-markdown rich-text min-w-0 break-words ${className}`}>
      <ReactMarkdown remarkPlugins={[remarkGfm]} rehypePlugins={sourceLines ? sourceLinePlugins : null} components={components} urlTransform={richUrl}>{children}</ReactMarkdown>
    </div>
  </DocHref.Provider>;
}
