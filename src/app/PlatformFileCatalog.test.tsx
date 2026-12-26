import { expect, it } from "vitest";
import { placeFor } from "../shared/resources/standard-actions";
import { fileActions, fileSource, type FileRow } from "./PlatformFileCatalog";
const base: FileRow = {id:"11",workspace_id:"22",workspace:"Test",name:"test.json",sha256:"a".repeat(64),mime:"application/json",size:12,created_at:0,kind:"asset",workflow_id:"33",run_id:"44"};
it("links each known origin to a concrete record in a separate tab", () => {
  expect(fileSource(base)).toMatch(/workspaces\/22\/workflows\/33\?execution=44$/);
  expect(fileSource({...base,kind:"artifact"})).toMatch(/workspaces\/22\/pipeline-runs\/44$/);
  const [, download, source] = fileActions(() => {});
  expect(source!.newTab).toBe(true);
  expect(source!.href!(base)).toContain("execution=44");
  expect(download!.href!(base)).toBe("/api/platform/monitor/files/catalog/11/content");
  expect(download!.download!(base)).toBe("test.json");
});
it("never fabricates a dashboard or an execution route when origin is absent", () => {
  const orphan={...base,workflow_id:null}; expect(fileSource(orphan)).toBeNull();
  expect(placeFor([fileActions(() => {})[2]!], orphan).unavailable).toBeTruthy();
});
