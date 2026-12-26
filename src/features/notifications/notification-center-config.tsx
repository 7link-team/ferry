import { commonText as t } from "../../shared/i18n/i18n";
import type { FormConfig, ListConfig } from "../../shared/resources/types";

export const categories = [
  "approval",
  "question",
  "conversation",
  "pipeline_failure",
  "pipeline_approval",
  "workflow_failure",
  "alert",
];
export type Item = { id: string; kind: string; created_at: number };
export type Mail = Item & { title: string; body: string; read_at: number | null };
type Attempt = {
  attempt_no: number;
  outcome: string;
  http_status: number | null;
  reason_code: string | null;
  duration_ms: number | null;
  started_at: number;
  finished_at: number | null;
};
export type Delivery = Item & {
  notification_id: string;
  provider: string;
  state: string;
  attempts: number;
  last_code: string | null;
  sent_at: number | null;
  history: Attempt[];
};
export const message = (key: string) => t("notifications:notification." + key);
export const push = (key: string) => t("resource-domain:push." + key);
export const kinds = [...categories.slice(0, -1), "alert_firing", "alert_recovered"];
export const kindLabel = (value: string) =>
  categories.includes(value) ? push(value) : kinds.includes(value) ? message(value) : message("unknown");
const states = ["pending", "leased", "sent", "cancelled", "dead"];
const providers = ["fcm", "apns", "unifiedpush"];
export const providerName = (value: string) =>
  ["FCM", "APNs", "UnifiedPush"][providers.indexOf(value)] ?? message("unknown");
const codes = [
  "accepted",
  "timeout",
  "rate_limited",
  "provider_error",
  "auth",
  "invalid_token",
  "rejected",
  "rotated",
  "expired",
  "revoked",
  "disabled",
  "stale",
  "unknown",
];
export const deliveryCode = (value: string | null) => (value && codes.includes(value) ? value : "—");
export function deliveryLabel(value: string) {
  if (value === "sent") return message("accepted");
  if (value === "started") return message("leased");
  return message([...states, "accepted", "temporary", "permanent"].includes(value) ? value : "unknown");
}
export function readRequest(ids: string[]) {
  if (!ids.length || ids.length > 100 || ids.some((id) => !/^\d+$/.test(id) || id.startsWith("0")))
    throw new Error(t("form.operationFailed"));
  return { ids: [...new Set(ids)] };
}
export function inboxPreferencesConfig(selected: string[]): FormConfig<Record<string, unknown>> {
  return {
    resource: "notification-preferences",
    heading: () => t("notifications:notification.preferences"),
    blank: Object.fromEntries(categories.map((k) => [k, selected.includes(k)])),
    sections: [
      {
        titleKey: "resource-domain:push.categories",
        fields: [
          ...categories.map((key) => ({
            key,
            label: "",
            labelKey: "resource-domain:push." + key,
            type: "switch" as const,
          })),
          {
            key: "categories",
            type: "custom",
            label: "",
            render: ({ draft }) => (
              <>
                {categories
                  .filter((k) => draft[k])
                  .map((k) => (
                    <input key={k} type="hidden" name="categories" value={k} />
                  ))}
              </>
            ),
          },
        ],
      },
    ],
  };
}

export function notificationColumns(date: (at: number | null) => string) {
  const created = {
    key: "created_at",
    label: t("notifications:created_at"),
    render: (row: Item) => date(row.created_at),
  };
  const kind = { key: "kind", label: push("categories"), render: (row: Item) => kindLabel(row.kind) };
  const state = t("notifications:state");
  const inbox: Pick<ListConfig<Mail>, "filters" | "columns"> = {
    filters: [
      {
        key: "unread",
        label: message("status"),
        type: "select",
        options: [
          { value: "true", label: message("unread") },
          { value: "false", label: message("read") },
        ],
      },
      {
        key: "category",
        label: kind.label,
        type: "select",
        options: categories.map((value) => ({ value, label: kindLabel(value) })),
      },
    ],
    columns: [
      {
        key: "title",
        label: t("notifications:subject"),
        render: (row) => <span className={row.read_at === null ? "font-semibold" : ""}>{row.title}</span>,
      },
      { key: "read_at", label: message("status"), render: (row) => message(row.read_at === null ? "unread" : "read") },
      created,
    ],
  };
  const deliveries: Pick<ListConfig<Delivery>, "filters" | "columns"> = {
    filters: [
      { key: "notification_id", label: message("id"), type: "text" },
      {
        key: "state",
        label: state,
        type: "select",
        options: states.map((value) => ({ value, label: deliveryLabel(value) })),
      },
      {
        key: "kind",
        label: kind.label,
        type: "select",
        options: kinds.map((value) => ({ value, label: kindLabel(value) })),
      },
      {
        key: "provider",
        label: push("channel"),
        type: "select",
        options: providers.map((value) => ({ value, label: providerName(value) })),
      },
    ],
    columns: [
      { key: "provider", label: push("channel"), render: (r) => providerName(r.provider) },
      { key: "state", label: state, render: (r) => deliveryLabel(r.state) },
      created,
      kind,
      { key: "attempts", label: message("attempts") },
      { key: "last_code", label: t("notifications:result"), render: (r) => deliveryCode(r.last_code) },
      { key: "sent_at", label: message("sentAt"), render: (r) => date(r.sent_at) },
      { key: "notification_id", label: message("id") },
      { key: "id", label: "ID" },
    ],
  };
  return { inbox, deliveries };
}
