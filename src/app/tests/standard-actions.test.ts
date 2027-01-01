import { describe, expect, it } from "vitest";
import "../../shared/i18n/i18n";
import { cloneDraft, cloneable, hasStoredSecret } from "../../shared/resources/standard-actions";
import { nav } from "../nav";
import { formConfigs, listConfigs } from "../resources";

const lists = listConfigs("1");
const forms = formConfigs("1");
const kinds = (key: string) => (lists[key]!.actions ?? []).map(action => action.kind).filter(Boolean).sort();
const ALL = ["clone", "delete", "edit", "view"];

/** The only lists that may offer less than view, edit, clone and delete, and why. */
const EXCEPTIONS: Record<string, { kinds: string[]; why: string }> = {
  marketplace: { kinds: ["view"], why: "synchronized from a source; it is deployed, not edited" },
  "alert-events": { kinds: ["view"], why: "history" },
  "health-observations": { kinds: [], why: "history; one row holds everything" },
  "application-health": { kinds: ["view"], why: "derived from health checks" },
  "notification-deliveries": { kinds: ["view"], why: "history" },
  "repository-events": { kinds: ["view"], why: "history" },
  "cron-runs": { kinds: ["view"], why: "history" },
  "deployment-revisions": { kinds: ["view"], why: "history" },
  "pipeline-runs": { kinds: ["view"], why: "history" },
  "pipeline-artifacts": { kinds: [], why: "build output; downloaded from its run" },
  activity: { kinds: [], why: "audit log" },
  members: { kinds: ["delete", "edit", "view"], why: "people join by invitation" },
  conversations: { kinds: ["edit", "view"], why: "has its own workspace; starting another is new, not a clone" },
};

describe("standard list actions", () => {
  it.each(Object.keys(lists))("%s offers view, edit, clone and delete unless listed as an exception", key => {
    expect(kinds(key)).toEqual(EXCEPTIONS[key]?.kinds ?? ALL);
  });

  it("covers every list in the menu", () => {
    const known = new Set([...Object.keys(lists), ...Object.values(lists).map(list => list.resource)]);
    const own = ["dashboard", "work-items", "okr-objectives", "okr-teams", "workspace-settings", "notification-inbox", "notification-push-deliveries"];
    expect(nav.flatMap(group => group.items).map(item => item.resource).filter(resource => !known.has(resource) && !own.includes(resource))).toEqual([]);
  });

  it.each(Object.keys(lists).filter(key => kinds(key).includes("clone")))("cloning %s asks for create permission and opens the create page of that record", key => {
    const list = lists[key]!, action = list.actions!.find(entry => entry.kind === "clone")!;
    expect(action.permission).toBe(`${list.permissionResource ?? list.resource}.create`);
    expect(action.to!({ id: "7" })).toMatchObject({ mode: "new" });
    expect(action.to!({ id: "7" })).not.toHaveProperty("id");
    expect(action.query!({ id: "7" })).toEqual({ copy: "7" });
  });
});

describe("clone values", () => {
  const record = { id: "7", version: 4, state: "online", name: "prod", created_at: 1, has_secret: true };
  it.each(Object.keys(lists).filter(key => kinds(key).includes("clone")))("%s never carries identity, version or state of a run", key => {
    const form = forms[key] ?? forms[lists[key]!.resource]!;
    const source = { ...form.blank, ...record, permissions: [], secret: "s", value: "v", kind: form.blank.kind ?? "", provider: form.blank.provider ?? "" };
    const draft = cloneDraft(form, source);
    for (const name of ["id", "version", "created_at", "has_secret", "secret"]) expect(draft[name] || undefined).toBeUndefined();
    if ("name" in form.blank) expect(draft.name).not.toBe("prod");
  });
  it("starts scheduled jobs, alert rules and health checks disabled", () => {
    for (const key of ["cron-jobs", "alert-rules", "health-checks"]) expect(cloneDraft(forms[key]!, { ...forms[key]!.blank, name: "a", enabled: true }).enabled).toBe(false);
  });
  it("copies a plain variable's value but not a secret's", () => {
    const form = forms.variables!;
    expect(cloneDraft(form, { name: "TOKEN", kind: "plain", value: "plain" })).toMatchObject({ name: "TOKEN_COPY", value: "plain" });
    expect(cloneDraft(form, { name: "TOKEN", kind: "secret", value: "leak" }).value).toBe("");
    expect(hasStoredSecret(form, { name: "TOKEN", kind: "plain", has_value: true })).toBe(false);
    expect(hasStoredSecret(form, { name: "TOKEN", kind: "secret", has_value: true })).toBe(true);
  });
  it("gives a cloned model its own connection and asks for the key again", () => {
    const form = forms["ai-models"]!, row = { name: "m", kind: "api", provider_id: "9", connection: { base_url: "https://x", credential_id: "8", version: 5 } };
    expect(cloneDraft(form, row)).toMatchObject({ provider_id: "0", connection: { base_url: "https://x", credential_id: "0", version: 0 } });
    expect(hasStoredSecret(form, row)).toBe(true);
    // A CLI on its own login has no connection, so its clone must not ask for a key.
    const native = { name: "cli", kind: "cli", runtime: "claude", provider_id: "0" };
    expect(cloneDraft(form, native).connection).toBeNull();
    expect(hasStoredSecret(form, native)).toBe(false);
  });
  it("offers only what can be created again", () => {
    expect(cloneable(forms.hosts!, { connection: "ssh" })).toBe(true);
    expect(cloneable(forms.hosts!, { connection: "runner" })).toBe(false);
    expect(cloneable(forms.deployments!, { target_kind: "blueprint" })).toBe(false);
    expect(cloneable(forms.members!)).toBe(false);
  });
});
