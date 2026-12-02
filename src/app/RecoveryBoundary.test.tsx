import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, it, vi } from "vitest";
import { commonText } from "../shared/i18n/i18n";
import { RecoveryBoundary } from "./RecoveryBoundary";

afterEach(() => vi.restoreAllMocks());

function Broken(): never { throw new TypeError("Cannot read properties of undefined (reading 'at')"); }

it("shows a reload screen instead of a blank page when rendering fails", async () => {
  Object.assign(globalThis, { IS_REACT_ACT_ENVIRONMENT: true });
  vi.spyOn(console, "error").mockImplementation(() => {});
  const element = document.createElement("div");
  document.body.append(element);
  const root = createRoot(element);
  await act(async () => root.render(<RecoveryBoundary><Broken /></RecoveryBoundary>));
  expect(element.querySelector("[role=alert]")?.textContent).toContain(commonText("app.crashed"));
  expect(element.querySelector("button")?.textContent).toBe(commonText("app.reload"));
  await act(async () => root.unmount());
  element.remove();
});
