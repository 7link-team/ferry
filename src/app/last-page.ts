import type { Identity } from "../shared/api/api";
import { currentLocale, localizedPath, stripLocalePrefix } from "../shared/i18n/locale";
import { parse } from "./router";

/** Per account, so people sharing a browser keep their own page. */
const key = (userId: string) => `ui.last-page.${userId}`;

export const isRootPath = () => stripLocalePrefix(location.pathname).replace(/\/$/, "") === "";

/** Workspace and platform pages this account can open now; never sign-in, account or join pages. */
function allowed(identity: Identity, path: string): boolean {
  if (!/^\/(workspaces\/[^/]|platform(\/|$))/.test(path)) return false;
  const { workspace } = parse(path, "");
  return workspace === "_platform" ? identity.user.is_superadmin
    : identity.workspaces.some(row => row.id === workspace || row.slug === workspace);
}

export function rememberPage(identity: Identity) {
  const path = stripLocalePrefix(location.pathname);
  const query = new URLSearchParams(location.search);
  // One-time authorization results must not be replayed on the next visit.
  if (query.has("authorization") || query.has("oauth_popup") || !allowed(identity, path)) return;
  try { localStorage.setItem(key(identity.user.id), path + location.search); } catch { /* Storage is optional. */ }
}

/** The page to reopen from the site root, in the current language. */
export function lastPage(identity: Identity): string | undefined {
  let saved: string | null = null;
  try { saved = localStorage.getItem(key(identity.user.id)); } catch { /* Storage is optional. */ }
  if (!saved || !allowed(identity, saved.split("?")[0]!)) return;
  return localizedPath(saved, currentLocale());
}
