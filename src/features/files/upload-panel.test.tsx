import { beforeAll, expect, it } from "vitest"
import { renderToStaticMarkup } from "react-dom/server"
import { i18n } from "../../shared/i18n/i18n"
import { UploadPanel, type UploadTask } from "./upload-panel"

beforeAll(async () => {
  await i18n.changeLanguage("en-US")
})

const render = (tasks: UploadTask[]) =>
  renderToStaticMarkup(
    <UploadPanel tasks={tasks} collapsed={false} onToggle={() => {}} onCancel={() => {}} onRetry={() => {}} onCancelAll={() => {}} onClose={() => {}} />
  )

it("lists each upload with its progress and outcome", () => {
  const html = render([
    { id: "1", name: "a.pdf", size: 1000, loaded: 500, state: "uploading" },
    { id: "2", name: "b.png", size: 10, loaded: 0, state: "queued" },
    { id: "3", name: "c.txt", size: 10, loaded: 10, state: "done" },
    { id: "4", name: "d.zip", size: 10, loaded: 0, state: "failed", error: "Name already exists" },
  ])
  expect(html).toContain("Uploading 1 of 4")
  expect(html).toContain("50%")
  expect(html).toContain('data-upload="queued"')
  expect(html).toContain("Name already exists")
  expect(html).toContain('aria-label="Cancel uploading a.pdf"')
  expect(html).toContain('aria-label="Retry uploading d.zip"')
  expect(html).toContain("Cancel all")
  expect(html).not.toContain('aria-label="Close uploads"')
})

it("can be closed once nothing is left to upload", () => {
  const html = render([
    { id: "3", name: "c.txt", size: 10, loaded: 10, state: "done" },
    { id: "4", name: "d.zip", size: 10, loaded: 0, state: "failed" },
  ])
  expect(html).toContain("1 uploaded, 1 failed")
  expect(html).toContain('aria-label="Close uploads"')
  expect(render([])).toBe("")
})
