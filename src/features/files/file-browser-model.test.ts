import { describe, expect, it } from "vitest"

it("restores file filters and presentation from URL without changing the addressed directory", () => {
  const params = new URLSearchParams(
    "directory=12&preview=13&q=report&layout=large&type=file&sort=updated&descending=1&view=files&kind=task"
  )
  const state = fileBrowserViewState(params)
  expect(state).toEqual({
    view: "large",
    query: "report",
    kind: "file",
    sort: "updated",
    descending: true,
  })
  const next = fileBrowserViewParams(params, {
    ...state,
    query: "revised",
    view: "details",
  })
  expect(next.get("directory")).toBe("12")
  expect(next.get("preview")).toBe("13")
  expect(next.has("layout")).toBe(false)
  // The page's own `view` and `kind` stay as they were.
  expect(next.get("view")).toBe("files")
  expect(next.get("kind")).toBe("task")
  expect(fileBrowserViewState(next)).toEqual({
    ...state,
    query: "revised",
    view: "details",
  })
  expect(
    fileBrowserViewState(new URLSearchParams("layout=bad&type=bad&sort=bad"))
  ).toEqual({
    view: "details",
    query: "",
    kind: "all",
    sort: "name",
    descending: false,
  })
})
import {
  directoryFromParam,
  directoryParam,
  classifyFilePresentation,
  fileBrowserChildren,
  fileBrowserEntries,
  fileBrowserRoots,
  mergeFileCollectionPages,
  fileSizeLabel,
  materializeDroppedEntries,
  parentFileBrowserDirectoryID,
  parseDroppedEntries,
  selectFileRange,
  visibleFileNodes,
  fileBrowserViewState,
  fileBrowserViewParams,
  type DroppedDataTransferItem,
  type DroppedFileSystemEntry,
  type FileBrowserNode,
} from "./file-browser-model"

const nodes: FileBrowserNode[] = [
  {
    id: "2",
    name: "file10.txt",
    kind: "file",
    size: 2048,
    updatedAt: "2026-09-18",
    revision: 1,
  },
  {
    id: "1",
    name: "file2.txt",
    kind: "file",
    size: 0,
    updatedAt: "2026-09-17",
    revision: 1,
  },
  { id: "3", name: "café", kind: "directory", revision: 1 },
]

describe("file browser navigation", () => {
  it("derives a stable parent from the authorized directory path", () => {
    expect(
      parentFileBrowserDirectoryID([
        { id: "root", name: "My files" },
        { id: "parent", name: "Projects" },
        { id: "current", name: "Current" },
      ])
    ).toBe("parent")
    expect(
      parentFileBrowserDirectoryID([{ id: "root", name: "My files" }])
    ).toBeUndefined()
    expect(parentFileBrowserDirectoryID([])).toBeUndefined()
  })
})

describe("file browser presentation", () => {
  it("classifies known files by detected MIME before extension with safe preview tiers", () => {
    expect(
      classifyFilePresentation({
        name: "renamed.bin",
        detectedType: "application/pdf; charset=binary",
      })
    ).toMatchObject({ category: "pdf", preview: "pdf", editable: false })
    expect(
      classifyFilePresentation({
        name: "budget.xlsx",
        detectedType:
          "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
      })
    ).toMatchObject({
      category: "spreadsheet",
      preview: "office",
      badge: "XLSX",
    })
    expect(classifyFilePresentation({ name: "main.ts" })).toMatchObject({
      category: "code",
      preview: "text",
      editable: true,
    })
    expect(
      classifyFilePresentation({
        name: "README",
        detectedType: "text/plain",
      })
    ).toMatchObject({ category: "text", preview: "text", editable: true })
    expect(classifyFilePresentation({ name: "backup.zip" })).toMatchObject({
      category: "archive",
      preview: "unsupported",
    })
    expect(
      classifyFilePresentation({
        name: "report.docx",
        detectedType: "application/zip",
      })
    ).toMatchObject({ category: "document", preview: "office" })
    expect(
      classifyFilePresentation({
        name: "slides.pptx",
        detectedType:
          "application/vnd.openxmlformats-officedocument.presentationml.presentation",
      })
    ).toMatchObject({ category: "presentation", preview: "office" })
    expect(
      classifyFilePresentation({
        name: "backup.zip",
        detectedType: "application/zip",
      })
    ).toMatchObject({ category: "archive", preview: "unsupported" })
    expect(classifyFilePresentation({ name: "opaque" })).toMatchObject({
      category: "unknown",
      preview: "unsupported",
      editable: false,
    })
  })

  it("sorts naturally with folders first without mutating authorized snapshots", () => {
    expect(
      visibleFileNodes(nodes, "", "all", "name", false, "en-US").map(
        (node) => node.id
      )
    ).toEqual(["3", "1", "2"])
    expect(
      visibleFileNodes(nodes, "", "all", "name", true, "en-US").map(
        (node) => node.id
      )
    ).toEqual(["3", "2", "1"])
    expect(nodes.map((node) => node.id)).toEqual(["2", "1", "3"])
  })
  it("filters normalized names and types only within the supplied page", () => {
    expect(
      visibleFileNodes(
        nodes,
        " CAFE\u0301 ",
        "directory",
        "name",
        false,
        "en-US"
      ).map((node) => node.id)
    ).toEqual(["3"])
    expect(
      visibleFileNodes(nodes, "file", "directory", "name", false, "en-US")
    ).toEqual([])
  })
  it("sorts sizes and timestamps with stable ID ties", () => {
    expect(
      visibleFileNodes(nodes, "", "file", "size", false, "en-US").map(
        (node) => node.id
      )
    ).toEqual(["1", "2"])
    expect(
      visibleFileNodes(nodes, "", "file", "updated", true, "en-US").map(
        (node) => node.id
      )
    ).toEqual(["2", "1"])
    expect(
      visibleFileNodes(
        [
          { id: "z", name: "x", kind: "file", revision: 1 },
          { id: "a", name: "x", kind: "file", revision: 1 },
        ],
        "",
        "all",
        "updated",
        false,
        "en-US"
      ).map((node) => node.id)
    ).toEqual(["a", "z"])
  })
  it("toggles by ID and ranges in current displayed order, including backwards", () => {
    const initial = new Set(["2"])
    expect([...selectFileRange(initial, nodes, "2", null, false)]).toEqual([])
    expect([...initial]).toEqual(["2"])
    expect([...selectFileRange(new Set(), nodes, "3", "2", true)]).toEqual([
      "2",
      "1",
      "3",
    ])
    expect([...selectFileRange(new Set(), nodes, "2", "3", true)]).toEqual([
      "2",
      "1",
      "3",
    ])
  })
  it("cannot range through filtered-out anchors or select unknown IDs", () => {
    expect([
      ...selectFileRange(new Set(), nodes.slice(0, 2), "1", "3", true),
    ]).toEqual(["1"])
    expect([
      ...selectFileRange(new Set(["1"]), nodes, "missing", "1", true),
    ]).toEqual(["1"])
  })
  it("formats zero, large and unavailable sizes without guessing", () => {
    expect(fileSizeLabel(0, "en-US")).toBe("0 B")
    expect(fileSizeLabel(2048, "en-US")).toBe("2 KiB")
    expect(fileSizeLabel(2 ** 31, "en-US")).toBe("2 GiB")
    for (const invalid of [undefined, -1, NaN, Infinity])
      expect(fileSizeLabel(invalid, "en-US")).toBe("\u2014")
  })
  it("maps only bounded, valid authorized API snapshots", () => {
    expect(
      fileBrowserRoots({
        items: [
          {
            id: "2",
            name: "Personal files",
            kind: "directory",
            scope: "personal",
            principal_id: "70",
            updated_at: "2026-09-18T12:00:00Z",
            revision: 1,
          },
        ],
      })
    ).toEqual([
      {
        id: "2",
        name: "Personal files",
        scope: "personal",
        ownerID: "70",
      },
    ])
    expect(
      fileBrowserChildren({
        path: [{ id: "2", name: "Tenant" }],
        items: [
          {
            id: "3",
            name: "Report.pdf",
            kind: "file",
            size: 42,
            updated_at: "2026-09-18T12:00:00Z",
            revision: 4,
            version: 2,
          },
        ],
        next_after: "3",
      })
    ).toEqual({
      path: [{ id: "2", name: "Tenant" }],
      nodes: [
        {
          id: "3",
          name: "Report.pdf",
          kind: "file",
          size: 42,
          updatedAt: "2026-09-18T12:00:00Z",
          detectedType: undefined,
          extension: undefined,
          version: "2",
          revision: 4,
        },
      ],
      nextAfter: "3",
    })
    expect(
      fileBrowserEntries({
        items: [
          {
            id: "4",
            name: "Deleted.txt",
            kind: "file",
            updated_at: "2026-09-18T12:00:00Z",
            revision: 5,
            restore_path: [
              { id: "2", name: "Tenant files" },
              { id: "3", name: "Reports" },
            ],
          },
        ],
      })
    ).toEqual({
      nodes: [
        {
          id: "4",
          name: "Deleted.txt",
          kind: "file",
          size: undefined,
          updatedAt: "2026-09-18T12:00:00Z",
          detectedType: undefined,
          extension: undefined,
          version: undefined,
          revision: 5,
          restorePath: [
            { id: "2", name: "Tenant files" },
            { id: "3", name: "Reports" },
          ],
        },
      ],
      nextAfter: "",
    })
  })
  it("maps the workspace, personal and read-only roots", () => {
    const root = (id: string, scope: string, extra: object = {}) => ({
      id,
      name: scope,
      kind: "directory",
      scope,
      updated_at: "2026-09-18T12:00:00Z",
      revision: 1,
      ...extra,
    })
    expect(
      fileBrowserRoots({
        items: [
          root("10", "workspace"),
          root("11", "personal", { principal_id: "70" }),
          root("1", "attachments", { readonly: true }),
          root("2", "conversations", { readonly: true }),
        ],
      })
    ).toEqual([
      { id: "10", name: "workspace", scope: "workspace", ownerID: "10" },
      { id: "11", name: "personal", scope: "personal", ownerID: "70" },
      { id: "1", name: "attachments", scope: "attachments", ownerID: "1", readonly: true },
      { id: "2", name: "conversations", scope: "conversations", ownerID: "2", readonly: true },
    ])
    // A personal root names its owner; nothing else does.
    expect(() => fileBrowserRoots({ items: [root("11", "personal")] })).toThrow("invalid_response")
    expect(() => fileBrowserRoots({ items: [root("10", "workspace", { principal_id: "70" })] })).toThrow("invalid_response")
    expect(() => fileBrowserRoots({ items: [root("10", "tenant")] })).toThrow("invalid_response")
  })
  it("rejects malformed or unbounded API snapshots", () => {
    expect(() =>
      fileBrowserEntries({
        items: [
          {
            id: "4",
            name: "Deleted.txt",
            kind: "file",
            updated_at: "2026-09-18T12:00:00Z",
            revision: 5,
            restore_path: [{ id: "not-an-id", name: "Secret" }],
          },
        ],
      })
    ).toThrow("invalid_response")
    expect(() =>
      fileBrowserRoots({
        items: [
          {
            id: "0",
            name: "Hidden",
            kind: "directory",
            scope: "personal",
            principal_id: "70",
            updated_at: "2026-09-18T12:00:00Z",
            revision: 1,
          },
        ],
      })
    ).toThrow("invalid_response")
    expect(() =>
      fileBrowserRoots({
        items: Array.from({ length: 101 }, (_, index) => ({
          id: String(index + 1),
          name: `Root ${index}`,
          kind: "directory",
          scope: "personal",
          principal_id: "70",
          updated_at: "2026-09-18T12:00:00Z",
          revision: 1,
        })),
      })
    ).toThrow("invalid_response")
    expect(() =>
      fileBrowserRoots({
        items: [
          {
            id: "2",
            name: "Department files",
            kind: "directory",
            scope: "department",
            updated_at: "2026-09-18T12:00:00Z",
            revision: 1,
          },
        ],
      })
    ).toThrow("invalid_response")
    expect(() =>
      fileBrowserChildren({
        path: [{ id: "2", name: "Tenant" }],
        items: [
          {
            id: "3",
            name: "one",
            kind: "directory",
            updated_at: "2026-09-18T12:00:00Z",
            revision: 1,
            version: 1,
          },
          {
            id: "3",
            name: "two",
            kind: "directory",
            updated_at: "2026-09-18T12:00:00Z",
            revision: 1,
            version: 1,
          },
        ],
        next_after: "invalid",
      })
    ).toThrow("invalid_response")
  })

  it("reads multiple dropped files with the plain file-list fallback", async () => {
    const files = [new File(["one"], "one.txt"), new File(["two"], "two.txt")]
    const entries = await parseDroppedEntries([], files)
    expect(entries.map(({ kind, name }) => [kind, name])).toEqual([
      ["file", "one.txt"],
      ["file", "two.txt"],
    ])
  })

  it("reads nested and empty dropped directories across every reader batch", async () => {
    const fileEntry = (name: string): DroppedFileSystemEntry => ({
      name,
      isFile: true,
      isDirectory: false,
      file: (success) => success(new File([name], name)),
    })
    const directoryEntry = (
      name: string,
      batches: DroppedFileSystemEntry[][]
    ): DroppedFileSystemEntry => ({
      name,
      isFile: false,
      isDirectory: true,
      createReader: () => {
        let index = 0
        return {
          readEntries: (success) => success(batches[index++] ?? []),
        }
      },
    })
    const root = directoryEntry("reports", [
      [fileEntry("one.txt")],
      [directoryEntry("empty", [[]]), fileEntry("two.txt")],
      [],
    ])
    const item: DroppedDataTransferItem = {
      kind: "file",
      getAsFile: () => null,
      webkitGetAsEntry: () => root,
    }

    expect(await parseDroppedEntries([item], [])).toEqual([
      {
        kind: "directory",
        name: "reports",
        children: [
          {
            kind: "file",
            name: "one.txt",
            file: expect.any(File),
          },
          { kind: "directory", name: "empty", children: [] },
          {
            kind: "file",
            name: "two.txt",
            file: expect.any(File),
          },
        ],
      },
    ])
  })

  it("bounds recursive directory depth and total dropped entries", async () => {
    const directory = (child?: DroppedFileSystemEntry) =>
      ({
        name: "folder",
        isFile: false,
        isDirectory: true,
        createReader: () => {
          let sent = false
          return {
            readEntries: (
              success: (entries: DroppedFileSystemEntry[]) => void
            ) => {
              const entries = sent || !child ? [] : [child]
              sent = true
              success(entries)
            },
          }
        },
      }) satisfies DroppedFileSystemEntry
    const item = (entry: DroppedFileSystemEntry): DroppedDataTransferItem => ({
      kind: "file",
      getAsFile: () => null,
      webkitGetAsEntry: () => entry,
    })

    await expect(
      parseDroppedEntries([item(directory(directory()))], [], { maxDepth: 1 })
    ).rejects.toThrow("drop_too_deep")
    await expect(
      parseDroppedEntries([], [new File([], "one"), new File([], "two")], {
        maxEntries: 1,
      })
    ).rejects.toThrow("drop_too_many_entries")
  })

  it("creates dropped directories before recursively uploading their contents", async () => {
    const operations: string[] = []
    await materializeDroppedEntries(
      "root",
      [
        {
          kind: "directory",
          name: "reports",
          children: [
            { kind: "directory", name: "empty", children: [] },
            {
              kind: "file",
              name: "report.txt",
              file: new File(["report"], "report.txt"),
            },
          ],
        },
        {
          kind: "file",
          name: "readme.txt",
          file: new File(["readme"], "readme.txt"),
        },
      ],
      async (parentID, name) => {
        operations.push(`mkdir:${parentID}:${name}`)
        return `${parentID}/${name}`
      },
      async (parentID, file) => {
        operations.push(`upload:${parentID}:${file.name}`)
      }
    )
    expect(operations).toEqual([
      "mkdir:root:reports",
      "mkdir:root/reports:empty",
      "upload:root/reports:report.txt",
      "upload:root:readme.txt",
    ])
  })
})

describe("organization file collection pagination", () => {
  const entry = (id: string) => ({
    id,
    name: id,
    kind: "directory",
    revision: 1,
    updated_at: "2026-10-09T00:00:00Z",
  })
  it("merges independent owner pages in file-ID order without duplicates", () => {
    expect(
      mergeFileCollectionPages([
        { items: [entry("9"), entry("2")] },
        { items: [entry("2"), entry("4")] },
      ]).items?.map((item) => item.id)
    ).toEqual(["2", "4", "9"])
  })
  it("stops at the earliest incomplete scan, even when that scan has no visible rows", () => {
    const result = mergeFileCollectionPages([
      { items: [], next_after: "5" },
      { items: [entry("3"), entry("8")], next_after: "10" },
    ])
    expect(result.items?.map((item) => item.id)).toEqual(["3"])
    expect(result.next_after).toBe("5")
  })
  it("keeps a merged page bounded without rounding snowflake IDs", () => {
    const start = 90071992547409930n
    const result = mergeFileCollectionPages([
      {
        items: Array.from({ length: 60 }, (_, i) =>
          entry(String(start + BigInt(i)))
        ),
      },
      {
        items: Array.from({ length: 60 }, (_, i) =>
          entry(String(start + 60n + BigInt(i)))
        ),
      },
    ])
    expect(result.items?.length).toBe(100)
    expect(result.next_after).toBe(String(start + 99n))
  })
  // A cursor is the last file ID a scan has covered, so a row with exactly that
  // ID belongs to this page; the next page starts after it.
  it("keeps the row whose ID is the boundary cursor on this page", () => {
    const result = mergeFileCollectionPages([
      { items: [entry("3"), entry("5")], next_after: "5" },
      { items: [entry("7")] },
    ])
    expect(result.items?.map((item) => item.id)).toEqual(["3", "5"])
    expect(result.next_after).toBe("5")
  })
  it("returns every row exactly once when the cursor is fed back", () => {
    const limit = 3
    const collection = (ids: number[]) => (after: string) => {
      const rest = ids.filter((id) => id > Number(after || "0"))
      const items = rest.slice(0, limit)
      return {
        items: items.map((id) => entry(String(id))),
        ...(rest.length > limit ? { next_after: String(items.at(-1)) } : {}),
      }
    }
    const collections = [
      collection([2, 4, 6, 8, 10]),
      collection([1, 3, 4, 5, 11]),
    ]
    const first = mergeFileCollectionPages(collections.map((load) => load("")))
    expect(first.next_after).toBeDefined()
    const second = mergeFileCollectionPages(
      collections.map((load) => load(first.next_after!))
    )
    expect(second.next_after).toBeUndefined()
    expect(
      [...(first.items ?? []), ...(second.items ?? [])].map((item) => item.id)
    ).toEqual(["1", "2", "3", "4", "5", "6", "8", "10", "11"])
  })
  it("rejects malformed owner results rather than silently hiding them", () => {
    expect(() => mergeFileCollectionPages([{ items: [entry("bad")] }])).toThrow(
      "invalid_response"
    )
  })
})

it("falls back to the layout and order stored in this browser", async () => {
  const { fileBrowserViewState } = await import("./file-browser-model")
  const stored = { view: "small" as const, sort: "size" as const, descending: true }
  expect(fileBrowserViewState(new URLSearchParams(""), stored)).toMatchObject(stored)
  expect(fileBrowserViewState(new URLSearchParams("layout=large&descending=0"), stored)).toMatchObject({ view: "large", sort: "size", descending: false })
})

describe("read-only roots in the URL", () => {
  it("names them, and still reads their ids", () => {
    expect(directoryParam("3")).toBe("knowledge")
    expect(directoryParam("5")).toBe("pipelines")
    expect(directoryParam("123711850725511168")).toBe("123711850725511168")
    expect(directoryFromParam("knowledge")).toBe("3")
    expect(directoryFromParam("workflows")).toBe("4")
    expect(directoryFromParam("3")).toBe("3")
    expect(directoryFromParam(null)).toBe(null)
  })
})
