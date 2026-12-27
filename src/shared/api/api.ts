import { prepareReport, resetReport } from "./clientInfo";
import { i18n } from "../i18n/i18n";
import { localeHeaders } from "../i18n/locale";
import { beginActivity } from "./progress";
import { observeRecoveryResponse, mayWrite, recoveryText } from "./availability";
import { clearSession, deferUnauthorized, observeSession, observeSessionIdentity, sessionGeneration, restoreInitialSession, waitForSessionRenewal } from "./session";

export interface AvatarValue {
  style: "portrait" | "adventurer" | "notionists" | "lorelei" | "pixel-art" | "pixel" | "initials" | "emoji" | "image";
  seed?: string | undefined;
  gender?: "neutral" | "male" | "female" | undefined;
  emoji?: string;
  image?: string;
}

export class ApiError extends Error {
  constructor(
    message: string,
    readonly status: number,
    readonly details?: unknown,
    readonly recovering = false,
  ) {
    super(message);
  }
}

/** Raw same-origin API requests retain streaming bodies and ordinary response handling. */
export async function localizedFetch(input: string, options: RequestInit = {}): Promise<Response> {
  const finish = beginActivity("request", input);
  try {
    if (input.startsWith("/api/")) await waitForSessionRenewal(input.slice(4));
    // Raw streams finish their initial request at headers, without consuming the body.
    const response = await fetch(input, { ...options, headers: localeHeaders(options.headers) });
    if (input.startsWith("/api/") && observeRecoveryResponse(response.status, response.headers?.get("x-error-code")) && mayWrite(options.method))
      throw new ApiError(recoveryText(options.method), response.status, undefined, true);
    return response;
  } finally { finish(); }
}

export async function api<T>(path: string, options: RequestInit = {}): Promise<T> {
  const finish = beginActivity("request", `/api${path}`);
  try { return await requestApi<T>(path, options); }
  finally { finish(); }
}

async function requestApi<T>(path: string, options: RequestInit): Promise<T> {
  let response: Response;
  let generation: AbortSignal;
  let finishReport: ReturnType<typeof prepareReport>;
  try {
    await waitForSessionRenewal(path);
    options.signal?.throwIfAborted();
    generation = sessionGeneration();
    const headers = new Headers(options.headers);
    if (!(options.body instanceof FormData) && !headers.has("Content-Type")) headers.set("Content-Type", "application/json");
    if (!headers.has("X-Ferry-Request")) headers.set("X-Ferry-Request", "1");
    const init: RequestInit = {
      ...options,
      credentials: "same-origin",
      headers: localeHeaders(headers),
    };
    finishReport = prepareReport(path, init);
    response = await fetch(`/api${path}`, init);
  } catch (error) {
    finishReport?.(false);
    if (error instanceof DOMException && error.name === "AbortError") throw error;
    throw new ApiError(i18n.t("errors.network"), 0);
  }
  if (!response.ok) finishReport?.(false);
  if (observeRecoveryResponse(response.status, response.headers?.get("x-error-code"))) {
    throw new ApiError(recoveryText(options.method), response.status, undefined, true);
  }
  const current = () => !generation.aborted && !options.signal?.aborted;
  if (response.status === 401 && current()) {
    // An expired access token is no sign-out: only a failed renewal, the event below
    // or another identity ends what belongs to this account.
    if ((!options.method || options.method === "GET") && await restoreInitialSession(path))
      return requestApi<T>(path, options);
    if (path !== "/sessions" && !deferUnauthorized()) window.dispatchEvent(new Event("ferry:unauthorized"));
  }
  const plainText = response.headers?.get("content-type")?.startsWith("text/plain") ?? false;
  const data = plainText ? {} : await readJson(response, options.signal).catch(error => { finishReport?.(false); throw error; });
  if (response.ok) {
    finishReport?.(!!data?.user?.id);
    if (options.method === "POST" && ["/setup", "/users", "/sessions", "/sessions/otp"].includes(path) && !data?.otp_required) resetReport();
  }
  if (response.ok && current()) {
    if (["/me", "/sessions", "/sessions/otp", "/setup"].includes(path)) observeSessionIdentity(data?.user?.id);
    if (path === "/me") observeSession(data.session);
    if (path === "/sessions" && options.method === "DELETE") clearSession();
  }
  if (!response.ok) throw new ApiError(data.error ?? (plainText ? await plainError(response) : undefined) ?? failure(response.status), response.status, data);
  return data as T;
}

/**
 * A successful response whose body was cut off or is not JSON (an interrupted
 * transfer, a proxy page) is a failed request, never an empty result: callers
 * would otherwise render `{}` as real data. Empty bodies stay `{}`.
 */
async function readJson(response: Response, signal?: AbortSignal | null): Promise<any> {
  const broken = (error?: unknown) => {
    if (signal?.aborted) throw error;
    if (!response.ok) return {};
    throw new ApiError(i18n.t("errors.network"), 0);
  };
  // Minimal stand-ins (tests, adapters) may only implement json().
  if (typeof response.text !== "function") return response.json().catch(broken);
  let text: string;
  try { text = await response.text(); }
  catch (error) { return broken(error); }
  if (!text.trim()) return {};
  try { return JSON.parse(text); }
  catch (error) { return broken(error); }
}

/** A generic, localized failure that still says which HTTP status came back. */
function failure(status: number) {
  return status ? i18n.t("errors.http", { status }) : i18n.t("errors.operation");
}

/**
 * Plain-text error bodies are shown only when Ferry wrote them: its localized
 * responses carry Content-Language. Proxy pages and framework rejections are not
 * user wording; they stay in the console.
 */
async function plainError(response: Response) {
  const text = (await response.text().catch(() => "")).trim();
  try {
    const parsed = JSON.parse(text) as { error?: unknown };
    if (typeof parsed?.error === "string" && parsed.error) return parsed.error;
  } catch { /* not Ferry's JSON error shape */ }
  const own = !!response.headers?.get("content-language");
  if (own && text && text.length <= 300 && !/<[a-z!/]/i.test(text)) return text;
  if (text) console.debug(`HTTP ${response.status} response body`, text.slice(0, 500));
  return undefined;
}

export const errorText = (error: unknown) =>
  error instanceof Error ? error.message : i18n.t("errors.operation");

export interface Workspace {
  avatar?: AvatarValue | null;
  timezone?: string | null;
  id: string;
  slug: string;
  name: string;
  role_name: string;
  /** owner: created it; member: joined with role_name; none: a platform administrator who has not joined. */
  relation?: "owner" | "member" | "none";
  permissions: string[];
}

export interface Identity {
  user: { id: string; email: string; name: string; is_superadmin: boolean; avatar?: AvatarValue | null | undefined };
  workspaces: Workspace[];
  cluster_machine_alerts?: boolean;
}

export interface Status {
  ok: boolean;
  version: string;
  protocol: number;
  instance_id: string;
  server_mode: boolean;
}
