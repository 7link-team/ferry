import { useEffect, useRef } from "react";
import { commonText as t } from "../../shared/i18n/i18n";
import type { FormConfig, FormField } from "../../shared/resources/types";
import { Button } from "../../shared/ui/button";
import "./notifications.css";

type Draft = Record<string, unknown>;
type Channel = { enabled: boolean; configured: boolean; paused: boolean };
type View = { enabled: boolean; fcm: Channel; apns: Channel; unifiedpush: { enabled: boolean } };
const key = (name: string) => "resource-domain:push." + name;
const credentials = ["account", "key", "team_id", "key_id", "bundle_id", "environment"];
const erased = Object.fromEntries(credentials.map((k) => ["push_" + k, undefined]));

function invalid(field: string): never {
  const name = field === "fcm" ? "account" : field === "apns" ? "key" : field;
  const frame = document.querySelector('[data-auto-field="push_' + name + '"]');
  const input = frame?.querySelector<HTMLElement>(
    "textarea,input:not([type=hidden]),[role=combobox],[role=checkbox],[role=switch]",
  );
  input?.focus();
  input?.scrollIntoView?.({ block: "center" });
  throw new Error(t(key("invalid")));
}

export function pushPatch(d: Draft) {
  const view = d.push as View | undefined;
  if (!view) return undefined;
  const patch: Draft = {};
  if (d.push_enabled !== view.enabled) patch.enabled = d.push_enabled;
  if (d.push_unifiedpush !== view.unifiedpush.enabled) {
    if (d.push_unifiedpush) invalid("unifiedpush");
    patch.unifiedpush = { enabled: false };
  }
  let available = false;
  for (const provider of ["fcm", "apns"] as const) {
    const old = view[provider],
      enabled = d["push_" + provider];
    const fields: Draft = {};
    const keys = provider === "fcm" ? ["account"] : credentials.slice(1);
    const replacing = keys.some((k) => !!d["push_" + k]);
    if (d["push_clear_" + provider]) {
      if (enabled || replacing) invalid(provider);
      patch[provider] = { enabled: false, clear: true };
      continue;
    }
    if (enabled !== old.enabled) fields.enabled = enabled;
    if (enabled && !old.configured && !replacing) invalid(provider);
    if (replacing) {
      if (provider === "fcm") {
        let data;
        try {
          data = JSON.parse(String(d.push_account));
        } catch {
          invalid("fcm");
        }
        if (
          data?.type !== "service_account" ||
          typeof data.project_id !== "string" ||
          !data.project_id.trim() ||
          !/^\S+@\S+$/.test(data.client_email) ||
          !String(data.private_key).includes("-----BEGIN PRIVATE KEY-----") ||
          ("token_uri" in data && data.token_uri !== "https://oauth2.googleapis.com/token")
        )
          invalid("fcm");
        fields.service_account_json = d.push_account;
      } else {
        if (!String(d.push_key).includes("-----BEGIN PRIVATE KEY-----")) invalid("apns");
        for (const id of ["team_id", "key_id"]) if (!/^[A-Z0-9]{10}$/.test(String(d["push_" + id]))) invalid(id);
        if (!d.push_bundle_id || !/^([A-Za-z0-9-]+\.)*[A-Za-z0-9-]+$/.test(String(d.push_bundle_id)))
          invalid("bundle_id");
        if (!["production", "sandbox"].includes(String(d.push_environment))) invalid("environment");
        for (const k of keys) fields[k] = d["push_" + k];
      }
    }
    if (enabled && (replacing || (old.configured && !old.paused))) available = true;
    if (Object.keys(fields).length) patch[provider] = fields;
  }
  if (patch.enabled && !available) invalid("enabled");
  return Object.keys(patch).length ? patch : undefined;
}

// ResourceForm serializes the entire draft. Project the platform fields unchanged
// and collapse only the push controls into the optional PATCH document.
export function settingsDraft(row: Draft) {
  const view = row.push as View | undefined;
  return {
    push: view,
    push_enabled: view?.enabled ?? false,
    push_fcm: view?.fcm.enabled ?? false,
    push_apns: view?.apns.enabled ?? false,
    push_unifiedpush: view?.unifiedpush.enabled ?? false,
    push_has_fcm: view?.fcm.configured,
    push_has_apns: view?.apns.configured,
    toJSON(this: Draft) {
      const rest = Object.fromEntries(
        Object.entries(this).filter(([k]) => k !== "toJSON" && k !== "push" && !k.startsWith("push_")),
      );
      return { ...rest, push: pushPatch(this) };
    },
  };
}

function PushHelp({ patch }: { patch: (d: Draft) => void }) {
  const ref = useRef<HTMLDivElement>(null);
  const current = useRef(patch);
  current.current = patch;
  useEffect(() => {
    const form = ref.current?.closest("form");
    // Allow the shared synchronous JSON serialization, then drop all credential fields.
    const clear = () => current.current(erased);
    // A browser may run microtasks between the native form listener and React's
    // delegated submit handler. Clear in the next task, after React serialized.
    const submit = () => window.setTimeout(clear, 0);
    form?.addEventListener("submit", submit);
    window.addEventListener("pagehide", clear);
    return () => {
      form?.removeEventListener("submit", submit);
      window.removeEventListener("pagehide", clear);
      clear();
    };
  }, []);
  return (
    <div ref={ref} data-push="enabled" className="flex flex-wrap items-center gap-2">
      <span>{t(key("replace"))}</span>
      <Button type="button" variant="outline" onClick={() => location.reload()}>
        {t("app.reload")}
      </Button>
    </div>
  );
}

export function pushSections<T extends Draft>(): FormConfig<T>["sections"] {
  const group = { group: "push", groupKey: key("title") };
  const sections: FormConfig<T>["sections"] = [
    {
      ...group,
      title: "Push",
      titleKey: key("title"),
      fields: [
        { key: "push_enabled", label: "", labelKey: key("enabled"), type: "switch", disabled: (d) => !d.push },
        {
          key: "push_help",
          label: "",
          type: "custom",
          render: ({ onPatch }) => <PushHelp patch={(p) => onPatch(p as Partial<T>)} />,
        },
      ],
    },
  ];
  for (const [provider, title] of [
    ["fcm", "FCM"],
    ["apns", "APNs"],
  ] as const) {
    const clear = "push_clear_" + provider;
    const fields: FormField<T>[] = [
      { key: "push_" + provider, type: "switch", label: title, disabled: (d) => !d.push || !!d[clear] },
      {
        key: "push_status_" + provider,
        type: "custom",
        label: "",
        render: ({ draft, onPatch, readOnly }) => {
          const channel = (draft.push as View | undefined)?.[provider];
          const clearing = !!draft[clear];
          return (
            <div data-push={provider} className="flex flex-wrap items-center gap-2">
              <span role="status">
                {t(key(channel?.paused ? "paused" : channel?.configured ? "configured" : "missing"))}
              </span>
              {channel?.configured && (
                <Button
                  type="button"
                  variant={clearing ? "outline" : "destructive"}
                  disabled={readOnly || !!draft["push_" + provider]}
                  aria-pressed={clearing}
                  onClick={() => {
                    if (!clearing && !window.confirm(t(key("confirmClear")))) return;
                    const reset = Object.fromEntries(
                      (provider === "fcm" ? ["account"] : credentials.slice(1)).map((k) => ["push_" + k, undefined]),
                    );
                    onPatch({ ...reset, [clear]: !clearing } as Partial<T>);
                  }}
                >
                  {clearing ? t("common.cancel") + " · " : ""}
                  {t(key("clear"))}
                </Button>
              )}
            </div>
          );
        },
      },
      {
        key: provider === "fcm" ? "push_account" : "push_key",
        label: "",
        labelKey: key(provider === "fcm" ? "account" : "key"),
        type: "secret",
        stored: "push_has_" + provider,
        replaceOnEdit: true,
        hideSecretStatus: true,
        span: 2,
        when: (d) => !!d.push && !d[clear],
      },
    ];
    if (provider === "apns") {
      for (const [name, label] of [
        ["team_id", "Team ID"],
        ["key_id", "Key ID"],
        ["bundle_id", "Bundle ID"],
      ] as const)
        fields.push({ key: "push_" + name, label, type: "text", when: (d) => !!d.push && !d[clear] });
      fields.push({
        key: "push_environment",
        type: "select",
        width: "full",
        label: "",
        labelKey: key("environment"),
        options: ["sandbox", "production"].map((value) => ({ value, label: "", labelKey: key(value) })),
        when: (d) => !!d.push && !d[clear],
      });
    }
    sections.push({ ...group, title, fields });
  }
  sections.push({
    ...group,
    title: "UnifiedPush",
    fields: [
      {
        key: "push_unifiedpush",
        label: "UnifiedPush",
        type: "switch",
        disabled: (d) => !(d.push as View | undefined)?.unifiedpush.enabled,
      },
      {
        key: "push_unavailable",
        label: "",
        type: "custom",
        render: () => <span data-push="unifiedpush">{t(key("unavailable"))}</span>,
      },
    ],
  });
  return sections;
}
