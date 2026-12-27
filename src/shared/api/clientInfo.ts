import { currentLocale, supportedLocales } from "../i18n/locale";

export const channels = ["alpha", "beta", "stable"] as const;
export type Channel = typeof channels[number];

export function normalizeVersion(input: unknown) {
  if (typeof input !== "string" || input.length > 39 ||
      !/^v?(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-alpha|-beta)?$/.test(input)) return;
  const version = input.replace(/^v/, "");
  if (version.split("-")[0]!.split(".").every(n => Number(n) <= 2147483647)) return version;
}

export function versionChannel(version: string): Channel {
  return version.endsWith("-beta") ? "beta" : version.endsWith("-alpha") ? "alpha" : "stable";
}

/** Both inputs must already be normalized. */
export function compareVersions(a: string, b: string) {
  const parts = (v: string) => v.split("-")[0]!.split(".").map(Number);
  const left = parts(a), right = parts(b);
  for (let i = 0; i < 3; i++) if (left[i] !== right[i]) return left[i]! - right[i]!;
  return channels.indexOf(versionChannel(a)) - channels.indexOf(versionChannel(b));
}

export function pageInfo(root: ParentNode = document) {
  function meta(name: string) {
    const tags = root.querySelectorAll<HTMLMetaElement>('meta[name="' + name + '"]');
    return tags.length === 1 ? tags[0]!.content : "";
  }
  const build = meta("client-build");
  return { version: normalizeVersion(meta("client-version")), build: /^[a-f0-9]{64}$/.test(build) ? build : undefined };
}

declare global {
  interface Window { readonly __CLIENT_SHELL__?: Record<string, unknown> | null }
}

function browserInfo() {
  const ua = navigator.userAgent;
  const browser = /\b(Edg(?:A|iOS)?|OPR|Firefox|FxiOS)\/(\d+)/.exec(ua)
    ?? /\b(Chrome|CriOS)\/(\d+)/.exec(ua) ?? /\b(Version)\/(\d+).*Safari\//.exec(ua);
  const names: Record<string, string> = { Edg: "Edge", EdgA: "Edge", EdgiOS: "Edge", OPR: "Opera", FxiOS: "Firefox", CriOS: "Chrome", Version: "Safari" };
  const os = /iPhone|iPad|iPod/.test(ua) ? "iOS" : /Android|Windows|CrOS|Mac OS X|Linux/.exec(ua)?.[0];
  return { ...pageInfo(), kind: "web", arch: "any", os,
    device: browser && (names[browser[1]!] ?? browser[1]) + " " + browser[2] };
}

export function clientHeader() {
  try {
    if (window.top !== window) return;
    const shell = "__CLIENT_SHELL__" in window;
    // Mobile shells released before this report carry only their marker; their version is unknown here.
    if (!shell && "__MOBILE_CLIENT__" in window && window.__MOBILE_CLIENT__ === true) return;
    const info: Record<string, unknown> | null | undefined = shell ? window.__CLIENT_SHELL__ : browserInfo();
    if (!info || (shell && !["desktop", "android", "ios"].includes(String(info.kind)))) return;
    const version = normalizeVersion(info.version);
    if (!version || typeof info.kind !== "string") return;
    const data: Record<string, string> = { kind: info.kind, version };
    if (typeof info.build === "string" && /^[a-zA-Z0-9._-]{1,64}$/.test(info.build)) data.build = info.build;
    for (const [key, max] of [["os", 24], ["os_version", 32], ["device", 80]] as const) {
      const value = info[key];
      if (typeof value === "string" && value && [...value].length <= max && !/[\p{Cc}\p{Cs}\p{Bidi_Control}]/u.test(value))
        data[key] = value;
    }
    const arch = info.arch === "arm64" || info.arch === "arm64-v8a" ? "aarch64" : info.arch;
    if (typeof arch === "string" && ["aarch64", "x86_64", "any"].includes(arch)) data.arch = arch;
    const language = currentLocale();
    if (supportedLocales.includes(language)) data.language = language;
    const bytes = new TextEncoder().encode(JSON.stringify(data));
    if (bytes.length <= 768) return btoa(String.fromCharCode(...bytes)).replaceAll("+", "-").replaceAll("/", "_").replace(/=+$/, "");
  } catch { /* Device reporting must never interrupt authentication. */ }
}

let identity = { sent: false, pending: false };
export function resetReport() { identity = { sent: false, pending: false }; }

/** Only a parsed, authenticated /me consumes the first report for this identity. */
export function prepareReport(path: string, options: RequestInit) {
  const state = identity;
  const method = options.method ?? "GET";
  const first = method === "GET" && path === "/me" && !state.sent && !state.pending;
  const post = method === "POST" && ["/setup", "/users", "/sessions", "/sessions/otp", "/sessions/refresh"].includes(path);
  if ((!first && !post) || options.credentials === "omit" || new Headers(options.headers).has("Authorization")) return;
  const value = clientHeader();
  if (!value || new URL("/api" + path, document.baseURI).origin !== location.origin) return;
  const headers = new Headers(options.headers);
  headers.set("X-Client-Info", value);
  options.headers = Object.fromEntries(headers);
  options.redirect = "error";
  if (first) {
    state.pending = true;
    return (ok: boolean) => { state.pending = false; state.sent ||= ok; };
  }
}
