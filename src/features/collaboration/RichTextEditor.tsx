import { useUpdateGuard } from "../../shared/api/updateSafety";
import { EditorContent, useEditor, useEditorState, type Editor } from "@tiptap/react";
import StarterKit from "@tiptap/starter-kit";
import Image from "@tiptap/extension-image";
import { Markdown } from "@tiptap/markdown";
import { Placeholder } from "@tiptap/extensions";
import { Bold, BookOpen, Code, Heading2, Heading3, Italic, Link2, List, ListOrdered, Paperclip, Quote, Strikethrough } from "lucide-react";
import { useEffect, useRef, useState, type ReactNode } from "react";
import { errorText } from "../../shared/api/api";
import { cn } from "cn";
import { InlineAlert } from "../../shared/ui/inline-alert";
import { Input } from "../../shared/ui/input";
import { DocPicker } from "./DocPicker";
import { docIdOf, docLink, fileMarkdown, knowledgeApi } from "./knowledge-api";
import { ct } from "./types";

export interface RichTextEditorProps {
  id?: string;
  workspace: string;
  value: string;
  onChange: (markdown: string) => void;
  label?: string;
  maxLength?: number;
  minHeight?: string;
}

/** Uploaded files and site paths are links too; scripts are not. */
const allowedUri = (url: string, validate: (url: string) => boolean) =>
  !!docIdOf(url) || /^\/api\/workspaces\/[^/]+\/collaboration-files\/\d+$/.test(url) || validate(url);

function Tool({ label, active = false, disabled = false, onClick, children }: { label: string; active?: boolean | undefined; disabled?: boolean; onClick: () => void; children: ReactNode }) {
  return <button type="button" title={label} aria-label={label} aria-pressed={active} disabled={disabled}
    onMouseDown={event => event.preventDefault()} onClick={onClick}
    className={cn("inline-flex size-11 shrink-0 items-center justify-center rounded-md text-muted-foreground hover:bg-accent hover:text-foreground disabled:opacity-40 sm:size-8", active && "bg-accent text-foreground")}>{children}</button>;
}

/**
 * Rich text that is stored as Markdown. People format with the toolbar or
 * type Markdown shortcuts; images, videos and files are uploaded by button,
 * paste or drop and go in as Markdown images or links; documents from the
 * knowledge base go in as `doc:` links. The source tab edits Markdown itself.
 */
export default function RichTextEditor({ id, workspace, value, onChange, label, maxLength = 100_000, minHeight = "min-h-40" }: RichTextEditorProps) {
  const [source, setSource] = useState(false);
  const [uploading, setUploading] = useState(0);
  const [error, setError] = useState("");
  const [linking, setLinking] = useState<string | null>(null);
  const [picking, setPicking] = useState(false);
  const fileInput = useRef<HTMLInputElement>(null);
  const initial = useRef(value);
  const latest = useRef(value);
  useUpdateGuard(() => uploading > 0 || picking || linking !== null || latest.current !== initial.current);
  const uploadRef = useRef<(files: File[], editor: Editor | null) => void>(() => {});

  const editor = useEditor({
    extensions: [
      StarterKit.configure({
        heading: { levels: [1, 2, 3] },
        link: { openOnClick: false, autolink: true, isAllowedUri: (url, ctx) => allowedUri(url, ctx.defaultValidate) },
      }),
      Image.configure({ inline: false }),
      Markdown,
      Placeholder.configure({ placeholder: ct("editor.placeholder") }),
    ],
    content: value,
    contentType: "markdown",
    editorProps: {
      attributes: {
        ...(id ? { id } : {}),
        ...(label ? { "aria-label": label } : {}),
        role: "textbox",
        "aria-multiline": "true",
        class: cn("conversation-markdown rich-text max-w-none px-3 py-2 text-base outline-none sm:text-sm", minHeight),
      },
      handlePaste: (_view, event) => {
        const files = Array.from(event.clipboardData?.files ?? []);
        if (!files.length) return false;
        uploadRef.current(files, null);
        return true;
      },
      handleDrop: (_view, event) => {
        const files = Array.from((event as DragEvent).dataTransfer?.files ?? []);
        if (!files.length) return false;
        event.preventDefault();
        uploadRef.current(files, null);
        return true;
      },
    },
    onUpdate: ({ editor }) => {
      const markdown = editor.getMarkdown();
      latest.current = markdown;
      onChange(markdown);
    },
    immediatelyRender: true,
  });

  // A value from outside (a reload or another tab) replaces the content.
  useEffect(() => {
    if (!editor || value === latest.current) return;
    latest.current = value;
    editor.commands.setContent(value, { contentType: "markdown", emitUpdate: false });
  }, [editor, value]);

  const insert = (markdown: string) => {
    if (!editor) return;
    if (source) {
      const next = `${latest.current}${latest.current && !latest.current.endsWith("\n") ? "\n\n" : ""}${markdown}\n`;
      latest.current = next;
      onChange(next);
      editor.commands.setContent(next, { contentType: "markdown", emitUpdate: false });
      return;
    }
    editor.chain().focus().insertContent(markdown, { contentType: "markdown" }).run();
  };

  uploadRef.current = (files: File[]) => {
    setError("");
    setUploading(count => count + files.length);
    void (async () => {
      for (const file of files) {
        try {
          const uploaded = await knowledgeApi.upload(workspace, file);
          insert(fileMarkdown(uploaded));
        } catch (failure) {
          setError(`${file.name}: ${errorText(failure)}`);
        } finally {
          setUploading(count => count - 1);
        }
      }
    })();
  };

  const state = useEditorState({
    editor,
    selector: ({ editor: e }) => e ? {
      bold: e.isActive("bold"), italic: e.isActive("italic"), strike: e.isActive("strike"),
      h2: e.isActive("heading", { level: 2 }), h3: e.isActive("heading", { level: 3 }),
      bullet: e.isActive("bulletList"), ordered: e.isActive("orderedList"),
      quote: e.isActive("blockquote"), code: e.isActive("codeBlock"), link: e.isActive("link"),
      href: (e.getAttributes("link").href as string | undefined) ?? "",
    } : null,
  });

  const chain = () => editor!.chain().focus();
  const applyLink = () => {
    if (!editor || linking === null) return;
    const href = linking.trim();
    if (!href) chain().extendMarkRange("link").unsetLink().run();
    else if (editor.state.selection.empty && !state?.link) chain().insertContent({ type: "text", text: href, marks: [{ type: "link", attrs: { href } }] }).run();
    else chain().extendMarkRange("link").setLink({ href }).run();
    setLinking(null);
  };

  const visual = !source;
  return <div className="min-w-0 rounded-md border bg-background focus-within:ring-2 focus-within:ring-ring/40" data-rich-editor>
    <div role="toolbar" aria-label={ct("editor.toolbar")} className="flex min-w-0 items-center gap-0.5 overflow-x-auto border-b px-1 py-1 sm:flex-wrap sm:overflow-visible">
      {visual && editor && <>
        <Tool label={ct("editor.bold")} active={state?.bold} onClick={() => chain().toggleBold().run()}><Bold className="size-4" /></Tool>
        <Tool label={ct("editor.italic")} active={state?.italic} onClick={() => chain().toggleItalic().run()}><Italic className="size-4" /></Tool>
        <Tool label={ct("editor.strike")} active={state?.strike} onClick={() => chain().toggleStrike().run()}><Strikethrough className="size-4" /></Tool>
        <Tool label={ct("editor.heading2")} active={state?.h2} onClick={() => chain().toggleHeading({ level: 2 }).run()}><Heading2 className="size-4" /></Tool>
        <Tool label={ct("editor.heading3")} active={state?.h3} onClick={() => chain().toggleHeading({ level: 3 }).run()}><Heading3 className="size-4" /></Tool>
        <Tool label={ct("editor.bulletList")} active={state?.bullet} onClick={() => chain().toggleBulletList().run()}><List className="size-4" /></Tool>
        <Tool label={ct("editor.orderedList")} active={state?.ordered} onClick={() => chain().toggleOrderedList().run()}><ListOrdered className="size-4" /></Tool>
        <Tool label={ct("editor.quote")} active={state?.quote} onClick={() => chain().toggleBlockquote().run()}><Quote className="size-4" /></Tool>
        <Tool label={ct("editor.code")} active={state?.code} onClick={() => chain().toggleCodeBlock().run()}><Code className="size-4" /></Tool>
        <Tool label={ct("editor.link")} active={state?.link} onClick={() => setLinking(linking === null ? state?.href ?? "" : null)}><Link2 className="size-4" /></Tool>
      </>}
      <Tool label={ct("editor.upload")} onClick={() => fileInput.current?.click()}><Paperclip className="size-4" /></Tool>
      <Tool label={ct("editor.insertDoc")} onClick={() => setPicking(true)}><BookOpen className="size-4" /></Tool>
      <div role="tablist" aria-label={ct("editor.sourceHelp")} className="ml-auto flex shrink-0 rounded-md border p-0.5 text-xs">
        {([false, true] as const).map(mode => <button key={String(mode)} type="button" role="tab" aria-selected={source === mode}
          onClick={() => { setSource(mode); setLinking(null); }}
          className={cn("min-h-10 rounded px-2 sm:min-h-7", source === mode ? "bg-accent font-medium text-foreground" : "text-muted-foreground")}>
          {mode ? ct("editor.source") : ct("editor.visual")}
        </button>)}
      </div>
      <input ref={fileInput} type="file" multiple hidden onChange={event => { const files = Array.from(event.target.files ?? []); event.target.value = ""; if (files.length) uploadRef.current(files, editor); }} />
    </div>
    {linking !== null && visual && <div className="flex min-w-0 flex-wrap items-center gap-2 border-b px-2 py-1.5">
      <Input autoFocus aria-label={ct("editor.linkUrl")} placeholder="https://" value={linking} className="min-h-11 min-w-0 flex-1 sm:min-h-8"
        onChange={event => setLinking(event.target.value)}
        onKeyDown={event => { if (event.key === "Enter") { event.preventDefault(); applyLink(); } if (event.key === "Escape") setLinking(null); }} />
      <button type="button" className="min-h-11 rounded-md border px-3 text-sm sm:min-h-8" onClick={applyLink}>{ct("editor.apply")}</button>
      {state?.link && <button type="button" className="min-h-11 rounded-md px-3 text-sm text-muted-foreground sm:min-h-8" onClick={() => { chain().extendMarkRange("link").unsetLink().run(); setLinking(null); }}>{ct("editor.unlink")}</button>}
    </div>}
    {uploading > 0 && <p role="status" className="border-b px-3 py-1 text-xs text-muted-foreground">{ct("editor.uploading", { count: uploading })}</p>}
    {error && <InlineAlert className="m-2" onDismiss={() => setError("")}>{error}</InlineAlert>}
    <div hidden={source}><EditorContent editor={editor} /></div>
    {source && <textarea aria-label={label ? `${label} · ${ct("editor.source")}` : ct("editor.source")} spellCheck={false} maxLength={maxLength}
      className={cn("block w-full min-w-0 resize-y bg-transparent px-3 py-2 font-mono text-base outline-none sm:text-sm", minHeight)}
      value={value}
      onChange={event => { latest.current = event.target.value; onChange(event.target.value); editor?.commands.setContent(event.target.value, { contentType: "markdown", emitUpdate: false }); }}
      onPaste={event => { const files = Array.from(event.clipboardData.files); if (files.length) { event.preventDefault(); uploadRef.current(files, editor); } }}
      onDrop={event => { const files = Array.from(event.dataTransfer.files); if (files.length) { event.preventDefault(); uploadRef.current(files, editor); } }} />}
    {picking && <DocPicker workspace={workspace} onClose={() => setPicking(false)} onPick={doc => { setPicking(false); insert(`[${doc.title.replace(/[[\]]/g, "")}](${docLink(doc.id)})`); }} />}
  </div>;
}
