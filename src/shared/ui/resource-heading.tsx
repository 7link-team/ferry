import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { api, errorText } from "../api/api";
import { LoadingSkeleton } from "./loading-skeleton";
import { InlineAlert } from "./inline-alert";
import { Button } from "./button";

export function ResourceHeadingLink({ href, label, icon }: { href: string; label: string; icon: ReactNode }) {
  return <Button asChild variant="outline" size="sm" className="min-h-11 min-w-11 max-md:px-0 xl:pointer-fine:min-h-8 xl:pointer-fine:min-w-0">
    <a href={href} aria-label={label} title={label}>{icon}<span className="hidden md:inline">{label}</span></a>
  </Button>;
}

/** Record identity stays outside tab panels and above section scrolling. */
export function ResourceHeading({ name, children, actions, loading = false }: {
  name: string;
  children?: ReactNode;
  actions?: ReactNode;
  loading?: boolean;
}) {
  const ref = useRef<HTMLElement>(null);
  useLayoutEffect(() => {
    const node = ref.current;
    const parent = node?.parentElement;
    if (!node || !parent) return;
    const measure = () => parent.style.setProperty("--resource-heading-height", `${node.getBoundingClientRect().height}px`);
    measure();
    const observer = typeof ResizeObserver === "undefined" ? undefined : new ResizeObserver(measure);
    observer?.observe(node);
    return () => { observer?.disconnect(); parent.style.removeProperty("--resource-heading-height"); };
  }, [name]);
  return <header ref={ref} data-resource-heading className="sticky top-0 z-20 min-w-0 shrink-0 border-b bg-background py-3">
    <div className="flex min-w-0 items-center gap-2">
      {loading ? <LoadingSkeleton variant="inline" className="flex-1" /> :
        <h2 className="line-clamp-2 min-w-0 flex-1 break-words text-base font-semibold [overflow-wrap:anywhere]" title={name}>{name}</h2>}
      {actions && <div data-resource-heading-actions className="flex shrink-0 items-center gap-1.5">{actions}</div>}
    </div>
    {children}
  </header>;
}

/** Detail shells that otherwise load their record only inside the first tab. */
export function RemoteResourceHeading({ endpoint, fallback, actions }: {
  endpoint: string;
  fallback: string;
  actions?: ReactNode;
}) {
  const [record, setRecord] = useState<{ endpoint: string; name?: string; error?: string }>();
  useEffect(() => {
    const controller = new AbortController();
    void api<{ name?: string; title?: string }>(endpoint, { signal: controller.signal })
      .then(row => { if (!controller.signal.aborted) setRecord({ endpoint, name: row.name || row.title || fallback }); })
      .catch(error => { if (!controller.signal.aborted) setRecord({ endpoint, error: errorText(error) }); });
    return () => controller.abort();
  }, [endpoint, fallback]);
  const current = record?.endpoint === endpoint ? record : undefined;
  return <ResourceHeading name={current?.name || fallback} loading={!current} actions={actions}>
    {current?.error && <InlineAlert>{current.error}</InlineAlert>}
  </ResourceHeading>;
}
