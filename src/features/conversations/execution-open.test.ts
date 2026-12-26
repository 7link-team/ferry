import { expect, it } from "vitest";
import { executionOpenKey, readExecutionOpen, writeExecutionOpen, type ExecutionOpenRecord } from "./execution-open";

it("V5 remembers both choices across reads, scoped by viewer and conversation", () => {
  const storage = sessionStorage;
  const key = executionOpenKey("1", "room/9");
  const row = ["1", "sub:1:a", "t:c"] as const;
  const other = ["1", "sub:1:b", "t:c"] as const;
  writeExecutionOpen(key, [[...row, true], [...other, false]], storage);
  expect(readExecutionOpen(key, storage)).toEqual([[...row, true], [...other, false]]);
  expect(readExecutionOpen(executionOpenKey("2", "room/9"), storage)).toEqual([]);
  expect(readExecutionOpen(executionOpenKey("1", "room/10"), storage)).toEqual([]);
  storage.removeItem(key);
});

it("V5 retains only the 200 most recent distinct row records and ignores invalid storage", () => {
  const storage = sessionStorage;
  const key = executionOpenKey("3", "room/9");
  const records: ExecutionOpenRecord[] = Array.from({ length: 201 }, (_, i) => ["1", "turn:1", "t:" + i, true]);
  writeExecutionOpen(key, [...records, ["1", "turn:1", "t:1", false]], storage);
  const loaded = readExecutionOpen(key, storage);
  expect(loaded).toHaveLength(200);
  expect(loaded[0]?.[2]).toBe("t:2");
  expect(loaded.at(-1)).toEqual(["1", "turn:1", "t:1", false]);
  storage.setItem(key, "invalid json");
  expect(readExecutionOpen(key, storage)).toEqual([]);
  storage.removeItem(key);
});
