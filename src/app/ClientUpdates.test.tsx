import { afterEach, describe, expect, it, vi } from "vitest";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { clientHeader, compareVersions, normalizeVersion, prepareReport, resetReport } from "../shared/api/clientInfo";
import { checkWeb, ClientUpdates, verifyEntry } from "./ClientUpdates";
import { canReload, registerSafety } from "../shared/api/updateSafety";
import { api } from "../shared/api/api";

const build = "a".repeat(64);
const target = { kind: "web", os: "any", arch: "any", package: "web" };
const reply = { schema: 1, state: "ok", server_version: "9.0.0", target, channel: "beta",
  latest: "1.0.0-beta", build, notes: null, action: "reload", url: null };
const html = '<meta name="client-version" content="1.0.0-beta"><meta name="client-build" content="' + build + '">';

afterEach(() => {
  vi.unstubAllGlobals();
  document.head.innerHTML = "";
});

describe("version and device contract", () => {
  it("orders numeric parts before exact release channels", () => {
    for (const [a,b] of [["1.0.0-beta","1.0.0-alpha"],["1.0.0","1.0.0-beta"],["0.10.0-alpha","0.9.9"]] as const)
      expect(compareVersions(a,b)).toBeGreaterThan(0);
    expect(normalizeVersion("v2147483647.2147483647.2147483647-alpha")).toHaveLength(38);
    for (const bad of ["01.2.3","1.2.3-rc","1.2.3+4","1.2.3-alpha.1","1.2.3\n","2147483648.0.0","vv1.2.3"])
      expect(normalizeVersion(bad)).toBeUndefined();
  });

  it("never substitutes page metadata for the shell", () => {
    document.head.innerHTML = html;
    const read = () => JSON.parse(atob(clientHeader()!.replaceAll("-", "+").replaceAll("_", "/")));
    expect(read()).toMatchObject({ kind: "web", arch: "any", build });
    vi.stubGlobal("__CLIENT_SHELL__", null);
    expect(clientHeader()).toBeUndefined();
    vi.stubGlobal("__CLIENT_SHELL__", { kind: "android", version: "2.0.0", arch: "arm64-v8a",
      device: "x".repeat(81), os: "Android", serial: "never" });
    expect(read()).toEqual({ kind: "android", version: "2.0.0", arch: "aarch64", os: "Android", language: expect.any(String) });
  });

  it("omits the sign-in client report from an older mobile shell", async () => {
    document.head.innerHTML = html;
    vi.stubGlobal("__MOBILE_CLIENT__", true);
    const fetch = vi.fn(async (_url: string, _options: RequestInit) => Response.json({}));
    vi.stubGlobal("fetch", fetch);
    await api("/sessions", { method: "POST" });
    const [url, options] = fetch.mock.calls[0]!;
    expect(url).toBe("/api/sessions");
    expect(new Headers(options.headers).has("X-Client-Info")).toBe(false);
  });
});

it("blocks leaving the desktop workspace for open dialogs and guards, except the update notice", () => {
  const canLeave = () => window.dispatchEvent(new Event("client-shell:before-leave", { cancelable: true }));
  const dialog = document.createElement("div");
  dialog.setAttribute("role", "dialog");
  document.body.append(dialog);
  try {
    expect(canLeave()).toBe(false);
    dialog.setAttribute("data-client-updates", "");
    expect(canLeave()).toBe(true);
    dialog.setAttribute("role", "alertdialog");
    expect(canLeave()).toBe(false);
    dialog.setAttribute("role", "dialog");
    const unregister = registerSafety(() => true);
    try { expect(canLeave()).toBe(false); } finally { unregister(); }
  } finally { dialog.remove(); }
  expect(canLeave()).toBe(true);
});

it("reserves a cold report until success and resets on identity changes", () => {
  document.head.innerHTML = html;
  resetReport();
  const first: RequestInit = {};
  const failed = prepareReport("/me", first);
  expect(new Headers(first.headers).get("X-Client-Info")).toMatch(/^[a-zA-Z0-9_-]{1,1024}$/);
  expect(first.redirect).toBe("error");
  const concurrent: RequestInit = {};
  prepareReport("/me", concurrent);
  expect(concurrent.headers).toBeUndefined();
  failed?.(false);
  const retry = prepareReport("/me", {});
  expect(retry).toBeTypeOf("function");
  retry?.(true);
  expect(prepareReport("/me", {})).toBeUndefined();
  resetReport();
  for (const options of [{ credentials: "omit" }, { headers: { Authorization: "Bearer test" } }] as RequestInit[]) {
    prepareReport("/me", options);
    expect(new Headers(options.headers).has("X-Client-Info")).toBe(false);
  }
  expect(prepareReport("/me", {})).toBeTypeOf("function");
  for (const path of ["/setup", "/users", "/sessions", "/sessions/otp", "/sessions/refresh"]) {
    const init: RequestInit = { method: "POST" };
    prepareReport(path, init);
    expect(new Headers(init.headers).has("X-Client-Info")).toBe(true);
  }
  for (const path of ["/sessions/challenge", "/client-updates", "/profile/sessions", "/status"]) {
    const init: RequestInit = { method: "POST" };
    prepareReport(path, init);
    expect(init.headers).toBeUndefined();
  }
  resetReport();
});

describe("anonymous update check", () => {
  it("never offers a downgrade or an operation on disabled and unavailable targets", async () => {
    for (const state of ["disabled", "unsupported", "unavailable"]) {
      vi.stubGlobal("fetch", vi.fn().mockResolvedValue(Response.json({
        ...reply, state, action: null, latest: null, build: null,
      }, { status: state === "unavailable" ? 503 : 200 })));
      const result = await checkWeb("beta", "0.1.0", build);
      expect(result.state).toBe(state === "unavailable" ? "offline" : state);
      expect(result.candidate).toBeUndefined();
    }
    const fetcher = vi.fn().mockResolvedValue(Response.json(reply));
    vi.stubGlobal("fetch", fetcher);
    expect((await checkWeb("beta", "1.0.0", build)).candidate).toBeUndefined();
    expect(fetcher).toHaveBeenCalledTimes(1);
  });

  it("verifies both meta fields even for a same-version rebuild", async () => {
    const fetcher = vi.fn().mockResolvedValueOnce(Response.json(reply)).mockResolvedValueOnce(new Response(html));
    vi.stubGlobal("fetch", fetcher);
    expect((await checkWeb("beta", "1.0.0-beta", "b".repeat(64))).state).toBe("available");
    expect(fetcher.mock.calls[0]?.[0]).toBe("/api/client-updates?kind=web&os=any&arch=any&channel=beta&package=web");
    for (const [, options] of fetcher.mock.calls)
      expect(options).toMatchObject({ credentials: "omit", redirect: "error", cache: "no-store" });
    fetcher.mockResolvedValueOnce(new Response(html.replace(build, "c".repeat(64))));
    expect(await verifyEntry(reply.latest, build, AbortSignal.timeout(1000))).toBe(false);
  });

  it("rejects legacy, misdirected and wrong-channel replies without following links", async () => {
    for (const data of [{ ...reply, schema: 2 }, { ...reply, latest: "2.0.0-alpha" },
      { ...reply, target: { ...target, arch: "x86_64" } }, { ...reply, url: "https://example.org" }, { ...reply, notes: undefined }]) {
      const fetcher = vi.fn().mockResolvedValue(Response.json(data));
      vi.stubGlobal("fetch", fetcher);
      expect((await checkWeb("beta", "0.1.0", build)).state).toBe("legacy");
      expect(fetcher).toHaveBeenCalledTimes(1);
    }
  });
});

it("requires route coverage and re-reads every guard immediately before reload", () => {
  expect(canReload()).toBe(false);
  const route = registerSafety(() => false, true);
  let dirty = false;
  const editor = registerSafety(() => dirty);
  expect(canReload()).toBe(true);
  dirty = true;
  expect(canReload()).toBe(false);
  editor();
  const broken = registerSafety(() => { throw Error(); });
  expect(canReload()).toBe(false);
  broken();
  route();
  expect(canReload()).toBe(false);
});

it("copies Web update feedback while the configured issue link carries no draft", async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  const writeText = vi.fn().mockResolvedValue(undefined);
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  try {
    await act(async () => root.render(<ClientUpdates />));
    await act(async () => window.dispatchEvent(new Event("client-updates:open")));
    const field = document.querySelector("textarea")!;
    field.closest("details")!.open = true;
    const copy = [...document.querySelectorAll("button")].find(button => button.textContent === "Copy feedback")!;
    expect(copy.disabled).toBe(true);
    const draft = "  The update stops at 50% & returns to the login screen.  ";
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(field, draft);
      field.dispatchEvent(new Event("input", { bubbles: true }));
    });
    expect(copy.disabled).toBe(false);
    const issue = document.querySelector<HTMLAnchorElement>('a[href$="/issues/new"]')!;
    expect(issue.href).toMatch(/^https:\/\/github\.com\/[^/]+\/[^/]+\/issues\/new$/);
    expect(issue.rel).toContain("noreferrer");
    await act(async () => copy.click());
    expect(writeText).toHaveBeenCalledExactlyOnceWith(draft);
    expect(field.value).toBe(draft);
  } finally {
    await act(async () => root.unmount());
    host.remove();
    Reflect.deleteProperty(navigator, "clipboard");
  }
});
