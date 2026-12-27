import { expect, it } from "vitest";
import { i18n } from "../shared/i18n/i18n";
import { directPeerRows, redisKeyspace } from "./PlatformMonitor";

it("explains an empty key browser with the keys held in each Redis database", async () => {
  await i18n.changeLanguage("en-US");
  expect(redisKeyspace({ info: { db0: "keys=0,expires=0", db3: "keys=12,expires=1", used_memory: "1153024" }, connection: { database: "0" } }))
    .toBe("Keys per database: db0 0, db3 12. This connection uses database 0. Ferry itself stores nothing in Redis, so an empty database is normal.");
  expect(redisKeyspace({ info: {}, connection: {} })).toContain("All databases are empty");
  expect(redisKeyspace({ info: {}, connection: {} })).toContain("database 0.");
});

it("lists named and unnamed Direct peers with their connection details", async () => {
  await i18n.changeLanguage("en-US");
  expect(directPeerRows()).toEqual([]);
  expect(directPeerRows({
    1: { name: "East", connected: true, connected_since_ms: 1000, clock_difference_ms: 0 },
    2: { connected: false, last_error: "peer closed" },
  })).toEqual([
    { name: "East", directState: "Connected", directSince: new Date(1000).toLocaleString(), directError: null, directClock: "0 ms" },
    { name: "2", directState: "Disconnected", directSince: null, directError: "peer closed", directClock: null },
  ]);
});
