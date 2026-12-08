import type { FilePage, FilesApi } from "./api"
import {
  fileBrowserChildren,
  fileBrowserEntries,
  fileBrowserRoots,
  fileID,
  type FileBrowserLocation,
  type FileBrowserNode,
  type FileBrowserRoot,
} from "./file-browser-model"

// What decides which roots a file view reads. The directory and the page
// within it are not part of it: moving between directories reads one
// directory, not the roots again.
export type FileCollectionScope = {
  workspace: string
  recycleBin: boolean
  reload: number
}

export type FileBrowserView = {
  roots: FileBrowserRoot[]
  path: FileBrowserLocation[]
  nodes: FileBrowserNode[]
  nextAfter: string
  // The directory listed, or null for the recycle bin and an empty view.
  directoryID: string | null
}

type FileCollectionAPI = Pick<FilesApi, "files" | "fileItems">

type FileCollections = {
  roots: FileBrowserRoot[]
  trashed: (after: string) => Promise<FilePage>
}

async function loadFileCollections(
  api: FileCollectionAPI
): Promise<FileCollections> {
  const pages: FilePage[] = []
  let after = ""
  do {
    const page = await api.files(after, "active")
    pages.push(page)
    if (
      page.next_after &&
      (!fileID.test(page.next_after) ||
        BigInt(page.next_after) <= BigInt(after || "0"))
    )
      throw new Error("invalid_response")
    after = page.next_after ?? ""
  } while (after)
  return {
    roots: pages.flatMap((page) => fileBrowserRoots(page)),
    trashed: (after) => api.files(after, "trashed"),
  }
}

// fileBrowserViewLoader reads one file view: the roots of a scope, then the
// directory or recycle-bin page asked for. The roots are read once per scope
// and kept, so moving between directories and pages costs one listing.
export function fileBrowserViewLoader(api: (workspace: string) => FileCollectionAPI) {
  let cached: { key: string; load: Promise<FileCollections> } | null = null
  return async (
    scope: FileCollectionScope,
    directoryID: string | null,
    after: string
  ): Promise<FileBrowserView> => {
    const key = JSON.stringify(scope)
    const client = api(scope.workspace)
    let entry = cached
    if (!entry || entry.key !== key) {
      const load = loadFileCollections(client)
      entry = cached = { key, load }
      // A failed read is not kept: the next view asks again.
      load.catch(() => {
        if (cached?.load === load) cached = null
      })
    }
    const { roots, trashed } = await entry.load
    if (scope.recycleBin)
      return {
        roots,
        path: [],
        ...fileBrowserEntries(await trashed(after)),
        directoryID: null,
      }
    const selected = directoryID ?? roots[0]?.id ?? null
    if (!selected)
      return { roots, path: [], nodes: [], nextAfter: "", directoryID: null }
    return {
      roots,
      ...fileBrowserChildren(await client.fileItems(selected, after)),
      directoryID: selected,
    }
  }
}
