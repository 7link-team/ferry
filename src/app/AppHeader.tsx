import { useLayoutEffect, useRef, useState, type AnchorHTMLAttributes, type ReactNode } from "react";
import { ChevronDown } from "lucide-react";
import { useTranslation } from "react-i18next";
import { cn } from "cn";
import { BrandIcon } from "../shared/site/BrandIcon";
import { useSiteSettings } from "../shared/site/settings";
import { Button } from "../shared/ui/button";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "../shared/ui/dropdown-menu";
import { ClientConnection } from "./ClientConnection";

export interface HeaderMenuItem {
  key: string;
  label: string;
  active: boolean;
  link: AnchorHTMLAttributes<HTMLAnchorElement>;
  /** A count shown inside the entry. */
  mark?: ReactNode;
  /** A control of its own beside the entry. */
  after?: ReactNode;
}
export interface HeaderMenu { label: string; items: HeaderMenuItem[] }

const width = (node: Element | null | undefined) => node?.getBoundingClientRect().width ?? 0;

/**
 * Keeps the bar on one row. What gives way, in this order: the names of the switchers (icons stay),
 * the end of the workspace name, the menu entries that no longer fit (they move into "More", never
 * the open one while there is any room), and last the site and workspace names. All of it depends on the menu and the
 * language, so it is measured instead of tied to a breakpoint. Returns the entries in "More".
 */
function useOneRow(menu: HeaderMenu | undefined) {
  const header = useRef<HTMLElement>(null);
  const [overflow, setOverflow] = useState("");
  const signature = menu?.items.map(item => `${item.key}:${item.label}:${item.active}:${!!item.after}`).join("|");
  useLayoutEffect(() => {
    const bar = header.current;
    if (!bar || typeof ResizeObserver === "undefined") return;
    const brand = bar.firstElementChild!, actions = bar.lastElementChild as HTMLElement;
    const nav = bar.querySelector<HTMLElement>("[data-header-menu]");
    const more = nav?.querySelector<HTMLElement>("[data-header-more]");
    const measure = () => {
      const entries = [...(nav?.querySelectorAll<HTMLElement>("[data-header-item]") ?? [])];
      delete bar.dataset.compact;
      for (const entry of entries) entry.hidden = false;
      if (more) more.hidden = true;
      let left = "";
      // Phones have their own short bar and a menu at the bottom.
      if (bar.clientWidth >= 640) {
        const style = getComputedStyle(bar), gap = parseFloat(style.columnGap) || 0;
        const inner = bar.clientWidth - parseFloat(style.paddingLeft) - parseFloat(style.paddingRight);
        const natural = () => { actions.style.flex = "0 0 auto"; const size = width(actions); actions.style.flex = ""; return size; };
        const middle = nav ?? (bar.children.length > 2 ? bar.children[1] : undefined);
        const between = nav ? parseFloat(getComputedStyle(nav).columnGap) || 0 : 0;
        const shown = !nav || getComputedStyle(nav).display !== "none";
        const sizes = shown ? entries.map(width) : [];
        const total = !shown ? 0 : nav ? sizes.reduce((sum, size) => sum + size, 0) + between * Math.max(0, sizes.length - 1) : width(middle);
        const room = (forActions: number) => inner - width(brand) - forActions - gap * (total ? 2 : 1);
        if (total > room(natural()) + 0.5) {
          bar.dataset.compact = "";
          // The workspace name keeps at least a few letters.
          const rem = parseFloat(getComputedStyle(document.documentElement).fontSize) || 16;
          const least = () => Math.min(natural(), rem * (actions.querySelector("[data-header-icon]") ? 20.5 : 17));
          let space = room(least());
          if (more) more.hidden = false;
          const moreSize = width(more);
          let open = entries.findIndex(entry => entry.dataset.active !== undefined);
          const smallest = total && nav ? Math.min(total, moreSize + (open < 0 ? 0 : sizes[open]! + between)) : total;
          if (space < smallest) { bar.dataset.compact = "tight"; space = room(natural()); }
          // Greatly enlarged text on a small window: like a phone, icons and one menu button.
          if (space < smallest && nav) { bar.dataset.compact = "least"; space = Math.max(moreSize, room(natural())); open = -1; }
          if (total <= space + 0.5) { if (more) more.hidden = true; }
          else {
            let used = moreSize + (open < 0 ? 0 : sizes[open]! + between), full = false;
            entries.forEach((entry, index) => {
              if (index === open) return;
              used += sizes[index]! + between;
              // Everything after the first entry that does not fit goes too: the order stays the menu's.
              full ||= used > space + 0.5;
              entry.hidden = full;
            });
            left = entries.filter(entry => entry.hidden).map(entry => entry.dataset.headerItem).join(" ");
          }
        }
      }
      setOverflow(left);
    };
    const observer = new ResizeObserver(measure);
    observer.observe(bar);
    observer.observe(actions);
    measure();
    void document.fonts?.ready.then(measure);
    return () => observer.disconnect();
  }, [signature]);
  return [header, overflow] as const;
}

const entry = (active: boolean) => cn(
  "inline-flex shrink-0 items-center whitespace-nowrap rounded-md px-3 py-1.5 text-sm font-medium transition-colors",
  active ? "sidebar-active-item bg-sidebar-primary font-semibold text-sidebar-primary-foreground" : "text-foreground hover:bg-accent hover:text-accent-foreground",
);

/** Shared application chrome, always one row; page-specific navigation and actions stay with their owners. */
export function AppHeader({ menu, navigation, actions, home }: {
  menu?: HeaderMenu;
  navigation?: ReactNode;
  actions: ReactNode;
  home?: AnchorHTMLAttributes<HTMLAnchorElement>;
}) {
  const { t } = useTranslation();
  const site = useSiteSettings();
  const [header, overflow] = useOneRow(menu);
  const hidden = new Set(overflow.split(" "));
  const brand = <><BrandIcon /><span data-header-name className="min-w-0 truncate max-sm:sr-only">{site.site_name || t("app.title")}</span></>;
  const brandClass = "flex min-h-11 min-w-11 max-w-full shrink-0 items-center gap-2 font-semibold tracking-tight max-sm:hidden sm:max-w-xs";
  return <header ref={header} data-app-header className="flex min-h-14 min-w-0 flex-nowrap items-center gap-x-4 border-b border-border bg-background px-4 py-2 max-sm:gap-x-2 max-sm:px-3">
    {home ? <a {...home} data-header-brand title={site.site_name || t("app.title")} className={brandClass}>{brand}</a> : <div data-header-brand className={brandClass}>{brand}</div>}
    {menu && <nav data-menu data-header-menu className="tab-row hidden shrink-0 items-center gap-1 md:flex" aria-label={menu.label}>
      {menu.items.map(item => <div key={item.key} data-header-item={item.key} data-active={item.active || undefined} className="flex shrink-0 items-center gap-1">
        <a {...item.link} aria-current={item.active ? "page" : undefined} className={entry(item.active)}>{item.label}{item.mark}</a>
        {item.after}
      </div>)}
      <div data-header-more hidden className="shrink-0">
        <DropdownMenu>
          <DropdownMenuTrigger asChild><Button variant="ghost" size="sm" className="min-h-11 gap-1 px-3 min-[1200px]:min-h-8">{t("app.more")}<ChevronDown aria-hidden className="size-4" /></Button></DropdownMenuTrigger>
          <DropdownMenuContent align="start" collisionPadding={8}>
            {menu.items.filter(item => hidden.has(item.key)).map(item => <DropdownMenuItem key={item.key} asChild className="min-h-11 min-[1200px]:min-h-8"><a {...item.link}>{item.label}{item.mark}</a></DropdownMenuItem>)}
          </DropdownMenuContent>
        </DropdownMenu>
      </div>
    </nav>}
    {navigation}
    <div className="ms-auto flex min-w-0 max-w-full flex-nowrap items-center justify-end gap-2 max-sm:gap-1"><ClientConnection />{actions}</div>
  </header>;
}
