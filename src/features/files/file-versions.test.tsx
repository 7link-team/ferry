import { act } from "react"
import { createRoot } from "react-dom/client"
import { afterEach, beforeAll, expect, it, vi } from "vitest"
import { i18n } from "../../shared/i18n/i18n"
import { FileVersionsDialog, type FileVersionsApi } from "./file-versions"

beforeAll(async () => {
  await i18n.changeLanguage("en-US")
})
afterEach(() => {
  document.body.innerHTML = ""
})

it("lists versions newest first and restores an earlier one at the revision it read", async () => {
  const api: FileVersionsApi = {
    list: vi.fn(async () => ({
      restorable: true,
      revision: 4,
      items: [
        { id: "v2", number: 2, current: true, created_at: "2026-12-08T10:00:00Z", created_by_name: "Ann", size: 2048, mime: "text/plain" },
        { id: "v1", number: 1, current: false, created_at: "2026-12-07T10:00:00Z", created_by_name: "Bo", size: 10, mime: "text/plain" },
      ],
    })),
    load: vi.fn(async () => new Blob(["x"])),
    download: vi.fn(async () => undefined),
    restore: vi.fn(async () => undefined),
  }
  const restored = vi.fn()
  const element = document.createElement("div")
  document.body.append(element)
  const root = createRoot(element)
  await act(async () =>
    root.render(<FileVersionsDialog node={{ id: "f", name: "plan.txt", kind: "file", revision: 4 }} api={api} onRestored={restored} onClose={() => {}} />)
  )
  const rows = [...document.querySelectorAll("[data-version]")]
  expect(rows.map((row) => row.getAttribute("data-version"))).toEqual(["2", "1"])
  expect(rows[0]!.getAttribute("data-version-current")).toBe("true")
  expect(rows[0]!.textContent).toContain("Ann")
  // Only an earlier version offers to restore.
  const restoreOf = (row: Element) => [...row.querySelectorAll("button")].find((b) => b.getAttribute("aria-label")?.includes("Restore"))!
  expect(restoreOf(rows[0]!).getAttribute("aria-disabled")).toBe("true")
  await act(async () => restoreOf(rows[0]!).click())
  expect(api.restore).not.toHaveBeenCalled()
  const restore = restoreOf(rows[1]!)
  await act(async () => restore.click())
  expect(api.restore).toHaveBeenCalledWith(expect.objectContaining({ id: "f" }), "v1", 4)
  expect(restored).toHaveBeenCalled()
  await act(async () => root.unmount())
})

it("only shows a read-only document's versions", async () => {
  const api: FileVersionsApi = {
    list: async () => ({ restorable: false, items: [{ id: "d", number: 1, current: true, created_at: "2026-12-08T10:00:00Z", size: 3, mime: "text/markdown" }] }),
    load: async () => new Blob(["x"]),
    download: async () => undefined,
    restore: async () => undefined,
  }
  const element = document.createElement("div")
  document.body.append(element)
  const root = createRoot(element)
  await act(async () => root.render(<FileVersionsDialog node={{ id: "d", name: "a.md", kind: "file", revision: 1, readonly: true }} api={api} onRestored={() => {}} onClose={() => {}} />))
  expect(document.body.textContent).toContain("knowledge base")
  expect(document.querySelector('[aria-label*="Restore"]')).toBeNull()
  await act(async () => root.unmount())
})
