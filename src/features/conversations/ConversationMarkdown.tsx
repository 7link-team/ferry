import { Children, createContext, isValidElement, memo, useContext, useEffect, useId, useRef, useState } from "react";
import type { ReactNode } from "react";
import ReactMarkdown, { defaultUrlTransform } from "react-markdown";
import type { Components } from "react-markdown";
import remarkGfm from "remark-gfm";
import DOMPurify from "dompurify";
import { useTranslation } from "react-i18next";
import { createThemeColorReader, useTheme } from "../../shared/theme/theme";
import { ConversationReport } from "./ConversationReport";
import { CollapsibleMessage } from "./CollapsibleMessage";
import { ConversationResourceLink, conversationResource } from "./ConversationResourceLink";
import { currentLocale, localizedPath } from "../../shared/i18n/locale";
import { sourceLinePlugins } from "../result-review/source-lines";
import { AttachmentView, previewableImage, type Attachment } from "./AttachmentView";
const MarkdownEndpoint = createContext<string | undefined>(undefined);
function MessageLink({ href, children }: { href?: string | undefined; children?: ReactNode }) {
  const endpoint = useContext(MarkdownEndpoint);
  const name = Children.toArray(children).filter(v => typeof v === "string").join("");
  const prefix = `/api${endpoint}/files/`;
  if (endpoint && href?.startsWith(prefix) && /^\d+$/.test(href.slice(prefix.length)) && /\.md$/i.test(name)) {
    return <ConversationReport href={href} name={name} renderContent={text => <ConversationMarkdown endpoint={endpoint}>{text}</ConversationMarkdown>} />;
  }
  // `doc:{id}` quotes a knowledge base document of this workspace.
  const doc = /^doc:(\d+)$/.exec(href ?? "")?.[1];
  const workspace = endpoint?.match(/^\/workspaces\/([^/]+)\//)?.[1];
  if (doc) return workspace
    ? <a href={`${localizedPath(`/workspaces/${workspace}/work-items`, currentLocale())}?view=knowledge&doc=${doc}`} target="_blank" rel="noopener noreferrer" data-doc-link={doc}>{children}</a>
    : <span data-doc-link={doc}>{children}</span>;
  const resource = conversationResource(href, endpoint);
  if (resource) return <ConversationResourceLink resource={resource}>{children}</ConversationResourceLink>;
  return <a href={href} target="_blank" rel="noopener noreferrer">{children}</a>;
}

// Mermaid's initialization is global. Keep configuration paired with its own render.
let diagramQueue: Promise<void> = Promise.resolve();

function MermaidDiagram({ source }: { source: string }) {
  const { t } = useTranslation("conversations");
  const { palette, resolved, custom, customLight, customDark } = useTheme();
  const themeKey = JSON.stringify([palette, resolved, custom, customLight, customDark]);
  const id = "conversation-diagram-" + useId().replace(/[^a-zA-Z0-9_-]/g, "");
  const renderVersion = useRef(0);
  const figure = useRef<HTMLElement>(null);
  const [result, setResult] = useState({ source: "", svg: "", error: false });
  useEffect(() => {
    let active = true;
    // Streaming answers can contain incomplete syntax. Wait for a short pause.
    const timer = setTimeout(async () => {
      try {
        if (source.length > 20_000 || /%%\{|^\s*---/.test(source)) throw new Error("Unsupported diagram configuration");
        const { default: mermaid } = await import("mermaid");
        if (!active || !figure.current) return;
        const read = createThemeColorReader(figure.current);
        const dark = resolved === "dark";
        const background = read("--card", dark ? "#171717" : "#ffffff");
        const text = read("--foreground", dark ? "#fafafa" : "#171717");
        const node = read("--muted", dark ? "#262626" : "#f5f5f5");
        const accent = read("--accent", node);
        const accentText = read("--accent-foreground", text);
        const border = read("--primary", text);
        const themeVariables = {
          darkMode: dark, background, textColor: text, lineColor: text,
          primaryColor: node, primaryTextColor: text, primaryBorderColor: border,
          secondaryColor: accent, secondaryTextColor: accentText, secondaryBorderColor: border,
          tertiaryColor: background, tertiaryTextColor: text, tertiaryBorderColor: border,
          mainBkg: node, nodeBorder: border, clusterBkg: node, clusterBorder: border,
          titleColor: text, edgeLabelBackground: background,
          actorBkg: node, actorTextColor: text, actorBorder: border,
          signalColor: text, signalTextColor: text, labelBoxBkgColor: background,
          labelTextColor: text, noteBkgColor: node, noteTextColor: text, noteBorderColor: border,
          activationBkgColor: accent, activationBorderColor: border,
          fontFamily: getComputedStyle(figure.current).fontFamily,
        };
        const renderId = `${id}-${++renderVersion.current}`;
        const job = diagramQueue.then(async () => {
          if (!active) return "";
          mermaid.initialize({ startOnLoad: false, securityLevel: "strict", theme: "base", themeVariables, htmlLabels: false, suppressErrorRendering: true, maxTextSize: 20_000, maxEdges: 500, flowchart: { htmlLabels: false } });
          return (await mermaid.render(renderId, source)).svg;
        });
        diagramQueue = job.then(() => undefined, () => undefined);
        const svg = await job;
        const safe = DOMPurify.sanitize(svg, { USE_PROFILES: { svg: true, svgFilters: true }, FORBID_TAGS: ["foreignObject", "script", "image", "use", "a"], FORBID_ATTR: ["href", "xlink:href"] });
        if (active) setResult({ source, svg: safe, error: false });
      } catch {
        if (active) setResult({ source, svg: "", error: true });
      }
    }, result.source === source ? 0 : 300);
    return () => { active = false; clearTimeout(timer); };
  }, [id, source, themeKey, resolved]);
  const current = result.source === source;
  return (
    <figure ref={figure} aria-label={t("diagram")} className="conversation-diagram my-4 min-w-0 max-w-full overflow-hidden rounded-lg border bg-card p-3 text-card-foreground">
      {!current ? <div role="status" aria-label={t("diagramLoading")} className="h-24 animate-pulse rounded bg-muted motion-reduce:animate-none" /> : result.error ? <p className="text-sm text-muted-foreground">{t("diagramError")}</p> : <div className="max-h-[32rem] max-w-full overflow-auto [&_svg]:h-auto [&_svg]:min-w-[40rem] [&_svg]:max-w-full" dangerouslySetInnerHTML={{ __html: result.svg }} />}
      <details key={String(current && result.error)} open={current && result.error ? true : undefined} className="mt-2 text-xs text-muted-foreground">
        <summary className="cursor-pointer py-2 focus-visible:outline focus-visible:outline-ring">{t("diagramSource")}</summary>
        <pre className="max-h-64 overflow-auto whitespace-pre p-2"><code>{source}</code></pre>
      </details>
    </figure>
  );
}

// Stable renderers retain diagram state and table scroll position during polling.
const markdownComponents: Components = {
    a: MessageLink,
    img: ({ node, src, alt }) => {
      if (node?.properties.dataInlineImage === "repeat") return null;
      if (node?.properties.dataInlineImage !== "attachment") return <span>{alt}</span>;
      return <img src={src} alt={alt} loading="lazy"
        className="inline-block max-h-64 max-w-full rounded-lg object-contain align-middle" />;
    },
    pre: ({ children, ...props }) => {
      const { "data-source-start": start, "data-source-end": end } = props as { "data-source-start"?: number; "data-source-end"?: number };
      const code = Children.toArray(children)[0];
      if (isValidElement<{ className?: string; children?: ReactNode }>(code) && code.props.className === "language-mermaid") {
        const diagram = <MermaidDiagram source={String(code.props.children ?? "").replace(/\n$/, "")} />;
        return start ? <div data-source-start={start} data-source-end={end}>{diagram}</div> : diagram;
      }
      return <pre data-source-start={start} data-source-end={end}>{children}</pre>;
    },
};

/** Keeps knowledge base `doc:` links; everything else uses the default safe list. */
const messageUrl = (url: string) => /^doc:\d+$/.test(url) ? url : defaultUrlTransform(url);

/** `sourceLines` marks each block with its source lines, for reviews. */
export function ConversationMarkdown({ children, endpoint, sourceLines = false }: { children: string; endpoint?: string | undefined; sourceLines?: boolean }) {
  return <MarkdownEndpoint.Provider value={endpoint}><div className="conversation-markdown"><ReactMarkdown remarkPlugins={[remarkGfm]} rehypePlugins={sourceLines ? sourceLinePlugins : null} components={markdownComponents} urlTransform={messageUrl}>{children}</ReactMarkdown></div></MarkdownEndpoint.Provider>;
}

interface MessageTree {
  type: string;
  tagName?: string;
  properties?: Record<string, unknown>;
  children?: MessageTree[];
}

function rehypeMessageLayout(endpoint: string, attachments: readonly Attachment[]) {
  const prefix = `/api${endpoint}/files/`;
  const previews = new Map<string, Attachment>();
  for (const attachment of attachments) {
    if (attachment.file_id && /^\d+$/.test(attachment.file_id) && previewableImage(attachment)) {
      previews.set(prefix + attachment.file_id, attachment);
    }
  }
  return () => (tree: unknown) => {
    const root = tree as MessageTree;
    const inline = new Set<string>();
    function visit(node: MessageTree) {
      if (node.type === "element" && node.tagName === "img" && typeof node.properties?.src === "string") {
        const attachment = previews.get(node.properties.src);
        if (attachment?.file_id) {
          node.properties.dataInlineImage = inline.has(attachment.file_id) ? "repeat" : "attachment";
          node.properties.alt ||= attachment.name;
          inline.add(attachment.file_id);
        }
      }
      for (const child of node.children ?? []) visit(child);
    }
    visit(root);
    // Pass the IDs from the rendered Markdown tree to its sibling attachment list.
    root.children = [{
      type: "element",
      tagName: "div",
      properties: { dataMessageImages: [...inline].join(",") },
      children: root.children ?? [],
    }];
  };
}

interface MessageLayout {
  endpoint: string;
  attachments: readonly Attachment[];
  reports: { name: string; href: string }[];
  streaming: boolean;
  expandForReading: boolean;
  agentDelivery: boolean;
  hideText: boolean;
}

const MarkdownMessageLayout = createContext<MessageLayout | undefined>(undefined);
const messageComponents: Components = {
  ...markdownComponents,
  div: function MessageBody({ node, children }) {
    const layout = useContext(MarkdownMessageLayout);
    const images = node?.properties.dataMessageImages;
    if (!layout || typeof images !== "string") return <div>{children}</div>;
    const { endpoint, attachments, reports, streaming, expandForReading, agentDelivery, hideText } = layout;
    const inline = new Set(images.split(","));
    const body = <>
      <CollapsibleMessage streaming={streaming} expandForReading={expandForReading}>
        <div className="conversation-markdown">{children}</div>
      </CollapsibleMessage>
      {reports.map(report => <ConversationReport key={report.href} {...report}
        renderContent={value => <ConversationMarkdown endpoint={endpoint}>{value}</ConversationMarkdown>} />)}
    </>;
    const files = attachments.map((attachment, index) =>
      <AttachmentView key={attachment.file_id ?? index} attachment={attachment} endpoint={endpoint}
        renderReport={agentDelivery ? text => <ConversationMarkdown endpoint={endpoint}>{text}</ConversationMarkdown> : undefined}
        imageInline={!!attachment.file_id && inline.has(attachment.file_id)} />);
    return <>
      {!hideText && (agentDelivery
        ? <div data-agent-text className="min-w-0 text-sm leading-relaxed break-words">{body}</div>
        : body)}
      {files.length > 0 && (agentDelivery
        ? <div className="grid max-w-xl gap-2" data-agent-files>{files}</div>
        : files)}
    </>;
  },
};

const NO_ATTACHMENTS: readonly Attachment[] = [];

/** Keep deliverables reachable even when the accompanying answer is folded. */
export const ConversationMessage = memo(function ConversationMessage({
  children, endpoint, streaming, expandForReading = false, attachments = NO_ATTACHMENTS,
  inlineImages = false, agentDelivery = false, hideText = false,
}: {
  children: string;
  endpoint: string;
  streaming: boolean;
  expandForReading?: boolean;
  attachments?: readonly Attachment[] | undefined;
  inlineImages?: boolean;
  agentDelivery?: boolean;
  hideText?: boolean;
}) {
  const reports: { name: string; href: string }[] = [];
  const prefix = `/api${endpoint}/files/`;
  const text = hideText ? "" : children.replace(/(?<!!)\[([^\]\n]+\.md)\]\(([^)\s]+)\)/gi, (original, name: string, href: string) => {
    if (!href.startsWith(prefix) || !/^\d+$/.test(href.slice(prefix.length))) return original;
    if (!reports.some(item => item.href === href)) reports.push({name,href});
    return "";
  });
  return <MarkdownEndpoint.Provider value={endpoint}>
    <MarkdownMessageLayout.Provider value={{ endpoint, attachments, reports, streaming, expandForReading, agentDelivery, hideText }}>
      <ReactMarkdown remarkPlugins={[remarkGfm]}
        rehypePlugins={[rehypeMessageLayout(endpoint, inlineImages ? attachments : NO_ATTACHMENTS)]}
        components={messageComponents} urlTransform={messageUrl}>{text}</ReactMarkdown>
    </MarkdownMessageLayout.Provider>
  </MarkdownEndpoint.Provider>;
});
