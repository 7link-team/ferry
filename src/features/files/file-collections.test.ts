import { describe, expect, it } from "vitest"
import { type FilePage } from "./api"
import {
  fileBrowserViewLoader,
  type FileCollectionScope,
} from "./file-collections"

const updated = "2026-10-09T00:00:00Z"

const root = (id: string, scope: string, extra: object = {}) => ({
  id,
  name: scope,
  kind: "directory",
  scope,
  revision: 1,
  updated_at: updated,
  ...extra,
})

function service(pages: Record<string, FilePage | Error> = {}) {
  const calls: string[] = []
  const api = (workspace: string) => ({
    files: async (after = "", state: "active" | "trashed" = "active") => {
      calls.push(`files ${workspace} ${state} ${after}`)
      const page = pages[`${workspace} ${state} ${after}`]
      if (page instanceof Error) throw page
      return (
        page ??
        (state === "trashed"
          ? { items: [] }
          : {
              items: [
                root("10", "workspace"),
                root("11", "personal", { principal_id: "9" }),
                root("1", "attachments", { readonly: true }),
              ],
            })
      )
    },
    fileItems: async (fileID: string, after = "") => {
      calls.push(`items ${workspace} ${fileID} ${after}`)
      return {
        items: [
          {
            id: "100",
            name: `child of ${fileID}`,
            kind: "file",
            revision: 1,
            updated_at: updated,
          },
        ],
        path: [{ id: fileID, name: `dir ${fileID}` }],
      }
    },
  })
  return {
    calls,
    load: fileBrowserViewLoader(
      api as unknown as Parameters<typeof fileBrowserViewLoader>[0]
    ),
  }
}

const scope: FileCollectionScope = { workspace: "7", recycleBin: false, reload: 0 }
const rootReads = (calls: readonly string[]) =>
  calls.filter((call) => !call.startsWith("items "))

describe("file browser view loading", () => {
  it("reads the roots and opens the first one", async () => {
    const { calls, load } = service()
    const view = await load(scope, null, "")
    expect(view.roots.map((r) => [r.scope, r.ownerID, r.readonly ?? false])).toEqual([
      ["workspace", "10", false],
      ["personal", "9", false],
      ["attachments", "1", true],
    ])
    expect(view.directoryID).toBe("10")
    expect(view.nodes[0]!.name).toBe("child of 10")
    expect(calls).toEqual(["files 7 active ", "items 7 10 "])
  })
  it("reads only the directory when moving between directories and pages", async () => {
    const { calls, load } = service()
    await load(scope, null, "")
    await load(scope, "11", "")
    await load(scope, "11", "100")
    expect(rootReads(calls)).toEqual(["files 7 active "])
    expect(calls.slice(1)).toEqual(["items 7 10 ", "items 7 11 ", "items 7 11 100"])
  })
  it("reads the roots again for another workspace or a reload", async () => {
    const { calls, load } = service()
    await load(scope, null, "")
    await load({ ...scope, reload: 1 }, null, "")
    await load({ ...scope, workspace: "8" }, null, "")
    expect(rootReads(calls)).toEqual(["files 7 active ", "files 7 active ", "files 8 active "])
  })
  it("pages the recycle bin without listing a directory", async () => {
    const { calls, load } = service({
      "7 trashed ": {
        items: [
          {
            id: "40",
            name: "old.txt",
            kind: "file",
            revision: 2,
            updated_at: updated,
            restore_path: [{ id: "10", name: "workspace" }],
          },
        ],
        next_after: "40",
      },
    })
    const bin = await load({ ...scope, recycleBin: true }, null, "")
    expect(bin.directoryID).toBeNull()
    expect(bin.nodes[0]!.restorePath).toEqual([{ id: "10", name: "workspace" }])
    expect(bin.nextAfter).toBe("40")
    await load({ ...scope, recycleBin: true }, null, "40")
    expect(calls).toEqual(["files 7 active ", "files 7 trashed ", "files 7 trashed 40"])
  })
  it("asks again after a failed read rather than keeping the failure", async () => {
    const { calls, load } = service({ "7 active ": new Error("offline") })
    await expect(load(scope, null, "")).rejects.toThrow("offline")
    await expect(load(scope, null, "")).rejects.toThrow("offline")
    expect(rootReads(calls)).toEqual(["files 7 active ", "files 7 active "])
  })
  it("refuses a root cursor that is not a file ID or does not advance", async () => {
    await expect(
      service({ "7 active ": { items: [], next_after: "x" } }).load(scope, null, "")
    ).rejects.toThrow("invalid_response")
    await expect(
      service({
        "7 active ": { items: [], next_after: "5" },
        "7 active 5": { items: [], next_after: "5" },
      }).load(scope, null, "")
    ).rejects.toThrow("invalid_response")
  })
})
