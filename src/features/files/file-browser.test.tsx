import { beforeAll, describe, expect, it } from "vitest"
import { renderToStaticMarkup } from "react-dom/server"
import { i18n } from "../../shared/i18n/i18n"
import messages from "../../shared/i18n/locales/files.json"
import { FileBrowser, type FileBrowserProps } from "./file-browser"
import { FileVisual } from "./file-type-icon"

const en = (key: keyof typeof messages, values: Record<string, string | number> = {}) =>
  messages[key][0]!.replace(/\{\{(\w+)\}\}/g, (_, name: string) => String(values[name]))

function render(props: Partial<FileBrowserProps> = {}) {
  return renderToStaticMarkup(
    <FileBrowser roots={[]} path={[]} nodes={[]} status="ready" {...props} />
  )
}

const workspaceRoot = { id: "10", name: "workspace", scope: "workspace" as const, ownerID: "10" }
const personalRoot = { id: "11", name: "personal", scope: "personal" as const, ownerID: "7" }
const attachmentsRoot = { id: "1", name: "attachments", scope: "attachments" as const, ownerID: "1", readonly: true }

beforeAll(async () => {
  await i18n.changeLanguage("en-US")
})

describe("FileBrowser", () => {
  it("separates unavailable, forbidden, loading, error and empty states", () => {
    for (const status of ["unavailable", "forbidden", "loading", "error"] as const) {
      expect(render({ status })).toContain(en(status))
      expect(render({ status })).not.toContain(en("empty"))
    }
    expect(render()).toContain(en("empty"))
  })
  it("keeps mobile folder navigation unavailable until the current file operation and reload finish", () => {
    const trigger = (props: Partial<FileBrowserProps>) =>
      render(props).match(/<button[^>]*aria-label="Open folders"[^>]*>/)?.[0]
    expect(trigger({ status: "loading" })).toContain('disabled=""')
    expect(trigger({ busy: true })).toContain('disabled=""')
    expect(trigger({})).not.toContain('disabled=""')
  })
  it("names and orders the workspace, personal and read-only roots", () => {
    const html = render({ roots: [attachmentsRoot, personalRoot, workspaceRoot] })
    for (const key of ["rootGroupStored", "rootGroupSources", "rootNameWorkspace", "rootNamePersonal", "rootNameAttachments"] as const)
      expect(html).toContain(en(key))
    // Storage first (workspace, then personal), then the read-only sources.
    expect(html.indexOf(en("rootGroupStored"))).toBeLessThan(html.indexOf(en("rootNameWorkspace")))
    expect(html.indexOf(en("rootNameWorkspace"))).toBeLessThan(html.indexOf(en("rootNamePersonal")))
    expect(html.indexOf(en("rootNamePersonal"))).toBeLessThan(html.indexOf(en("rootGroupSources")))
    expect(html.indexOf(en("rootGroupSources"))).toBeLessThan(html.indexOf(en("rootNameAttachments")))
    expect(html.match(/data-root-group=/g)).toHaveLength(2)
    // Raw scope names from the server are not shown.
    expect(html).not.toContain(">workspace<")
  })
  it("fills its parent without introducing a nested viewport height", () => {
    const html = render()
    expect(html).toContain("h-full min-h-0 min-w-0")
    expect(html).not.toContain("calc(100svh")
  })
  it("never displays supplied stale files or roots after access fails", () => {
    for (const status of ["forbidden", "error", "loading", "unavailable"] as const) {
      const html = render({
        status,
        roots: [{ ...workspaceRoot, ownerName: "Hidden root" }],
        path: [{ id: "secret-space", name: "Hidden path" }],
        nodes: [{ id: "secret", name: "hidden.txt", kind: "file", revision: 1 }],
      })
      expect(html).not.toContain("hidden.txt")
      expect(html).not.toContain('data-file-id="secret"')
      expect(html).not.toContain("Hidden root")
      expect(html).not.toContain("Hidden path")
    }
  })
  it("rejects unbounded or duplicate-ID pages instead of quietly truncating", () => {
    const nodes = Array.from({ length: 101 }, (_, id) => ({
      id: String(id),
      name: `secret${id}`,
      kind: "file" as const,
      revision: 1,
    }))
    expect(render({ nodes })).toContain(en("invalidPage"))
    expect(render({ nodes })).not.toContain("secret0")
    expect(render({ nodes: [nodes[0]!, nodes[0]!] })).toContain(en("invalidPage"))
  })
  it("escapes file names and keeps selection controls opt-in", () => {
    const html = render({
      roots: [personalRoot],
      path: [{ id: "11", name: "personal" }],
      nodes: [{ id: "1", name: "<script>bad</script>", kind: "file", size: 0, revision: 1 }],
      onUploadEntries: async () => true,
    })
    expect(html).not.toContain("<script>bad</script>")
    expect(html).toContain("&lt;script&gt;")
    expect(html).toContain("0 B")
    expect(html).toContain('aria-label="Selection mode"')
    expect(html).not.toContain('type="checkbox"')
    expect(html).toContain('aria-label="Details view"')
    expect(html).not.toContain("<h1")
    expect(html).toContain(`>${en("rootNamePersonal")}<`)
    expect(html).toContain(`>${en("recycleBin")}<`)
  })
  it("shows paste in the directory toolbar when a scoped clipboard is available", () => {
    const html = render({
      path: [{ id: "10", name: "workspace" }],
      clipboard: { action: "copy", count: 2 },
      onPaste: async () => true,
    })
    expect(html).toContain('aria-label="Paste 2 items"')
  })
  it("offers no writes in read-only locations", () => {
    const html = render({ roots: [attachmentsRoot], path: [{ id: "1", name: "attachments" }] })
    // As in the reference, write controls stay visible but disabled.
    const folder = html.match(/<button[^>]*aria-label="New folder"[^>]*>/)?.[0] ?? ""
    expect(folder).toContain('disabled=""')
  })
  it("uses category-specific file icons for known formats", () => {
    const html = render({
      nodes: [
        { id: "1", name: "contract.pdf", kind: "file", detectedType: "application/pdf", revision: 1 },
        { id: "2", name: "budget.xlsx", kind: "file", extension: "xlsx", revision: 1 },
        { id: "3", name: "main.ts", kind: "file", extension: "ts", revision: 1 },
      ],
      onPreview: async () => new Blob(),
      onOpenNewTab: () => undefined,
      onMoveTo: async () => true,
    })
    expect(html).toContain('data-file-category="pdf"')
    expect(html).toContain('data-file-category="spreadsheet"')
    expect(html).toContain('data-file-category="code"')
    expect(html.match(/data-file-open-icon/g)?.length).toBe(3)
    expect(html).toContain('aria-label="Open contract.pdf"')
    expect(html.match(/draggable="true"/g)?.length).toBe(3)
  })
  it("keeps thumbnails and fallback icons at the same visual size", () => {
    const node = { id: "image-1", name: "photo.png", kind: "file" as const, detectedType: "image/png", revision: 1 }
    const compact = renderToStaticMarkup(<FileVisual node={node} />)
    const large = renderToStaticMarkup(<FileVisual node={node} size="large" />)
    expect(compact).toContain("size-9")
    expect(compact).toContain("size-full")
    expect(large).toContain("size-16")
    expect(large).toContain("size-full")
  })
  it("keeps recycle-bin navigation and empty state separate from file roots", () => {
    const html = render({
      recycleBin: true,
      nodes: [{ id: "trashed-folder", name: "Deleted reports", kind: "directory", revision: 2 }],
      onOpenRecycleBin: () => undefined,
    })
    expect(html).not.toContain(en("noRoots"))
    expect(html).not.toContain(en("folders"))
    const navigation = html.match(/<nav aria-label="File roots"[\s\S]*?<\/nav>/)?.[0]
    expect(navigation).toBeDefined()
    expect(navigation).not.toContain("Deleted reports")
    expect(html).toContain("Deleted reports")
    const empty = render({ recycleBin: true, onOpenRecycleBin: () => undefined })
    expect(empty).toContain(en("emptyRecycleBin"))
    expect(empty).not.toContain(en("noRoots"))
    expect(empty).not.toContain(en("empty"))
  })
  it("shows a localized restore location without exposing an unavailable path", () => {
    const localized = render({
      recycleBin: true,
      roots: [workspaceRoot],
      nodes: [{
        id: "4",
        name: "Deleted.txt",
        kind: "file",
        revision: 2,
        restorePath: [{ id: "10", name: "workspace" }, { id: "3", name: "Reports" }],
      }],
    })
    expect(localized).toContain(`${en("restoreLocation")}: ${en("rootNameWorkspace")} / Reports`)
    const unavailable = render({ recycleBin: true, nodes: [{ id: "5", name: "Hidden.txt", kind: "file", revision: 2 }] })
    expect(unavailable).toContain(`${en("restoreLocation")}: ${en("restoreLocationUnavailable")}`)
  })
  it("provides equivalent nonempty file messages in every language", () => {
    for (const [key, values] of Object.entries(messages)) {
      expect(values, key).toHaveLength(6)
      const placeholders = (text: string) => text.match(/\{\{\w+\}\}/g)?.sort() ?? []
      for (const text of values) {
        expect(text.trim(), key).not.toBe("")
        expect(placeholders(text), key).toEqual(placeholders(values[0]!))
      }
    }
  })
})
