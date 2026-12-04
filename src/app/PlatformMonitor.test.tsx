import { expect, it } from "vitest";
import { i18n } from "../shared/i18n/i18n";
import { redisKeyspace } from "./PlatformMonitor";

it("explains an empty key browser with the keys held in each Redis database", async () => {
  await i18n.changeLanguage("en-US");
  expect(redisKeyspace({ info: { db0: "keys=0,expires=0", db3: "keys=12,expires=1", used_memory: "1153024" }, connection: { database: "0" } }))
    .toBe("Keys per database: db0 0, db3 12. This connection uses database 0. Ferry itself stores nothing in Redis, so an empty database is normal.");
  expect(redisKeyspace({ info: {}, connection: {} })).toContain("All databases are empty");
  expect(redisKeyspace({ info: {}, connection: {} })).toContain("database 0.");
});
