import { describe, expect, it } from "vitest";
import { settingsDraft, pushPatch } from "./PushSettings";
import { deliveryCode, deliveryLabel, readRequest } from "./notification-center-config";
import { commonText } from "../../shared/i18n/i18n";

const view = {
  enabled: false,
  fcm: { enabled: false, configured: true, paused: false },
  apns: { enabled: false, configured: false, paused: false },
  unifiedpush: { enabled: false },
};
const draft = settingsDraft({ push: view });
const wire = (change: Record<string, unknown>) =>
  JSON.parse(JSON.stringify({ version: 7, registration_enabled: false, ...draft, ...change }));

describe("platform push", () => {
  it("preserves old settings and never echoes read-only state", () => {
    expect(wire({})).toEqual({ version: 7, registration_enabled: false });
    expect(wire({ push_enabled: true, push_fcm: true }).push).toEqual({ enabled: true, fcm: { enabled: true } });
    expect(wire({ push_clear_fcm: true }).push).toEqual({ fcm: { enabled: false, clear: true } });
    expect(wire({ push_clear_fcm: false }).push).toBeUndefined();
  });
  it("blocks unavailable channels, incomplete replacements and conflicting changes", () => {
    for (const patch of [
      { push_enabled: true },
      { push_unifiedpush: true },
      { push_apns: true },
      { push_team_id: "ABCDEFGHIJ" },
      { push_clear_fcm: true, push_fcm: true },
      { push_clear_fcm: true, push_account: "{}" },
    ]) {
      expect(() => wire(patch)).toThrow(commonText("resource-domain:push.invalid"));
    }
  });
  it("requires all five APNs values and an explicit environment", () => {
    const fields = {
      key: "-----BEGIN PRIVATE KEY-----\nAA==\n-----END PRIVATE KEY-----",
      team_id: "ABCDEFGHIJ",
      key_id: "0123456789",
      bundle_id: "org.example.app",
      environment: "sandbox",
    };
    const change = Object.fromEntries(Object.entries(fields).map(([k, v]) => ["push_" + k, v]));
    expect(pushPatch({ ...draft, ...change })).toEqual({ apns: fields });
    for (const key of Object.keys(change)) expect(() => wire({ ...change, [key]: "" })).toThrow();
    expect(() => wire({ ...change, push_bundle_id: "org..app" })).toThrow();
    expect(() => wire({ ...change, push_environment: "other" })).toThrow();
  });
  it("never uses invalid JSON as error text", () => {
    expect(() => wire({ push_account: "malformed input" })).toThrow(commonText("resource-domain:push.invalid"));
  });
});
describe("personal inbox and redacted delivery records", () => {
  it("rejects invalid IDs and limits the raw batch before deduplication", () => {
    expect(readRequest(["101", "101", "102"])).toEqual({ ids: ["101", "102"] });
    expect(readRequest(Array(100).fill("1"))).toEqual({ ids: ["1"] });
    for (const ids of [[], ["0"], ["-1"], ["1.1"], Array(101).fill("1")]) expect(() => readRequest(ids)).toThrow();
  });
  it("maps acceptance and active attempts without displaying unexpected values", () => {
    expect(deliveryLabel("sent")).toBe(commonText("notifications:notification.accepted"));
    expect(deliveryLabel("started")).toBe(commonText("notifications:notification.leased"));
    expect(deliveryLabel("unexpected")).toBe(commonText("notifications:notification.unknown"));
    expect(deliveryCode("unexpected")).toBe("—");
    expect(deliveryCode("timeout")).toBe("timeout");
    expect(deliveryCode(null)).toBe("—");
  });
});
