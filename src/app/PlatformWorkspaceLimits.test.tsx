import { act, useState } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, it, vi } from "vitest";
import { PlatformWorkspaceLimits } from "./PlatformWorkspaceLimits";

afterEach(() => { document.body.innerHTML = ""; });

const change = (element: HTMLInputElement | HTMLSelectElement, value: string) => {
  const setter = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(element), "value")!.set!;
  setter.call(element, value);
  element.dispatchEvent(new Event(element instanceof HTMLSelectElement ? "change" : "input", { bubbles: true }));
};

it("follows the platform by default, and sets its own size, unlimited or back to the platform", async () => {
  const patches = vi.fn();
  function Harness() {
    const [draft, setDraft] = useState<Record<string, unknown>>({ platform_file_limits: { file_upload_bytes: 1024 ** 2, file_total_bytes: null }, file_used_bytes: 2048 });
    return <PlatformWorkspaceLimits draft={draft} readOnly={false} onPatch={patch => { patches(patch); setDraft(value => ({ ...value, ...patch })); }} />;
  }
  const element = document.createElement("div");
  document.body.append(element);
  const root = createRoot(element);
  await act(async () => root.render(<Harness />));
  const [upload, total] = [...element.querySelectorAll<HTMLSelectElement>("[data-workspace-limit] select")];
  expect(upload!.value).toBe("inherit");
  expect(total!.value).toBe("inherit");
  expect(element.querySelector("[data-file-used]")?.textContent).toContain("2 KiB");

  // Its own total starts from 10 GiB and is edited in GiB.
  await act(async () => change(total!, "custom"));
  expect(patches).toHaveBeenLastCalledWith({ file_limits: { file_total_bytes: 10 * 1024 ** 3 } });
  const size = element.querySelector<HTMLInputElement>('[data-workspace-limit="file_total_bytes"] input[type="number"]')!;
  expect(size.value).toBe("10");
  await act(async () => change(size, "200"));
  expect(patches).toHaveBeenLastCalledWith({ file_limits: { file_total_bytes: 200 * 1024 ** 3 } });

  // Unlimited is null; following the platform drops the key.
  await act(async () => change(upload!, "unlimited"));
  expect(patches).toHaveBeenLastCalledWith({ file_limits: { file_total_bytes: 200 * 1024 ** 3, file_upload_bytes: null } });
  await act(async () => change(total!, "inherit"));
  expect(patches).toHaveBeenLastCalledWith({ file_limits: { file_upload_bytes: null } });
  await act(async () => root.unmount());
});
