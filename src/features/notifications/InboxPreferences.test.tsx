import { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import { InboxPreferences } from "../../app/pages/InboxPreferences";
import { commonText } from "../../shared/i18n/i18n";

it("submits only the full personal selection with PUT and reloads after a stale write", async () => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  vi.stubGlobal(
    "ResizeObserver",
    class {
      observe() {}
      unobserve() {}
      disconnect() {}
    },
  );
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  const close = vi.fn();
  const forbidden = vi.fn();
  const writes: unknown[] = [];
  let version = 0;
  vi.stubGlobal(
    "fetch",
    vi.fn(async (url: string, options: RequestInit = {}) => {
      expect(url).toBe("/api/workspaces/2/notification-preferences/1");
      if (options.method) {
        writes.push([options.method, JSON.parse(String(options.body))]);
        if (!version) {
          version = 1;
          return Response.json({}, { status: 409 });
        }
      }
      return Response.json({ version, categories: version ? ["question"] : [] });
    }),
  );
  try {
    history.replaceState({}, "", "/en-US/workspaces/2/notification-inbox");
    await act(async () => root.render(<InboxPreferences workspace="2" close={close} forbidden={forbidden} />));
    const switches = () => Array.from(host.querySelectorAll<HTMLButtonElement>('[role="switch"]'));
    expect(switches()).toHaveLength(7);
    expect(switches().every((control) => control.getAttribute("aria-checked") === "false")).toBe(true);
    await act(async () => switches()[6]!.click());
    const submit = () =>
      host.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await act(async () => {
      submit();
    });
    expect(writes).toEqual([["PUT", { version: 0, categories: ["alert"] }]]);
    expect(close).not.toHaveBeenCalled();
    expect(host.querySelector("[role=alert]")?.textContent).toContain(commonText("form.refreshRetry"));
    await act(async () => host.querySelector("button")!.click());
    expect(switches()[1]!.getAttribute("aria-checked")).toBe("true");
    expect(switches()[6]!.getAttribute("aria-checked")).toBe("false");
    await act(async () => switches()[1]!.click());
    await act(async () => {
      submit();
    });
    expect(writes[1]).toEqual(["PUT", { version: 1, categories: [] }]);
    expect(close).toHaveBeenCalledTimes(1);
    expect(forbidden).not.toHaveBeenCalled();
  } finally {
    await act(async () => root.unmount());
    host.remove();
    vi.unstubAllGlobals();
  }
});
