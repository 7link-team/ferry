import { useCallback, useEffect, useRef, useState, useSyncExternalStore } from "react";
import { Dialog } from "radix-ui";
import { ResourceTable } from "../resources/ResourceTable";
import { useQueryValue } from "../router";
import { ApiError, api } from "../../shared/api/api";
import { base, deleteResource, getResource } from "../../shared/api/resource";
import { commonText as t } from "../../shared/i18n/i18n";
import type { ListConfig } from "../../shared/resources/types";
import { formatDate, useWorkspaceTimezone } from "../../shared/timezone";
import { Button } from "../../shared/ui/button";
import { usePhone } from "../../shared/ui/use-phone";
import { InboxPreferences } from "./InboxPreferences";
import {
  type Item,
  type Delivery,
  type Mail,
  deliveryCode,
  deliveryLabel,
  message,
  push,
  kinds,
  kindLabel,
  providerName,
  readRequest,
  notificationColumns,
} from "../../features/notifications/notification-center-config";
import "../../features/notifications/notifications.css";

function subscribeDesktop(notify: () => void) {
  if (!window.matchMedia) return () => {};
  const media = window.matchMedia("(min-width:1200px)");
  media.addEventListener("change", notify);
  return () => media.removeEventListener("change", notify);
}
function PhonePages({ total, size }: { total: number; size: number }) {
  const [page, setPage] = useQueryValue("page", 1);
  return (
    <nav aria-label={t("table.pagination")} className="flex flex-wrap items-center gap-2">
      <Button variant="outline" disabled={page <= 1} onClick={() => setPage(page - 1)}>
        {t("table.previous")}
      </Button>
      <span>
        {page} / {Math.max(1, Math.ceil(total / size))}
      </span>
      <Button variant="outline" disabled={page * size >= total} onClick={() => setPage(page + 1)}>
        {t("table.next")}
      </Button>
    </nav>
  );
}

export function MachineJoinAlerts({ revision = 0, timezone = null, standalone = false }: {
  revision?: number;
  timezone?: string | null;
  standalone?: boolean;
}) {
  type Join = { id: string; name: string; fingerprint: string; created_at: number };
  const [joins, setJoins] = useState<Join[]>();
  const [error, setError] = useState(false);
  const [attempt, retry] = useState(0);
  useEffect(() => {
    const request = new AbortController();
    setError(false);
    void api<{ items: Join[] }>("/platform/machine-join-alerts", { signal: request.signal })
      .then(({ items }) => { if (!request.signal.aborted) setJoins(items); })
      .catch(() => { if (!request.signal.aborted) setError(true); });
    return () => request.abort();
  }, [revision, attempt]);
  if (error) return <Button onClick={() => retry(n => n + 1)}>{t("common.retry")}</Button>;
  if (!joins) return standalone ? <p role="status">{t("common.loading")}</p> : null;
  if (!joins.length) return standalone ? <p>{t("table.empty")}</p> : null;
  return (
    <section aria-label={t("cluster.machineJoined")} className={standalone ? "min-w-0" : "mb-3 max-h-48 overflow-y-auto rounded-xl border p-3"}>
      <ul className="space-y-2">
        {joins.map(join => (
          <li key={join.id} className="break-all">
            <p>{t("cluster.machineJoined")} ? {join.name}</p>
            <p className="text-sm text-muted-foreground">{formatDate(join.created_at, timezone)} ? {join.fingerprint}</p>
          </li>
        ))}
      </ul>
    </section>
  );
}

export function NotificationCenter({
  workspace,
  inbox,
  permissions,
  machineAlerts,
}: {
  workspace: string;
  inbox: boolean;
  permissions: Set<string>;
  machineAlerts?: boolean | undefined;
}) {
  const resource = inbox ? "notification-inbox" : "notification-push-deliveries";
  const timezone = useWorkspaceTimezone();
  const date = (at: number | null) => (at == null ? "—" : formatDate(at, timezone));
  const desktop = useSyncExternalStore(
    subscribeDesktop,
    () => window.matchMedia?.("(min-width:1200px)").matches ?? false,
  );
  const phone = usePhone();
  const [preferences, setPreferences] = useState(false);
  const [denied, setDenied] = useState(false);
  const forbidden = useCallback(() => setDenied(true), []);
  const [unread, setUnread] = useState<number>();
  const [revision, setRevision] = useState(0);
  const [detail, setDetail] = useState<Mail | Delivery>();
  const [loading, setLoading] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [countError, setCountError] = useState(false);
  const generation = useRef(0);
  const counts = useRef(0);
  const reload = useCallback(() => setRevision((n) => n + 1), []);
  const count = useCallback(() => {
    if (!inbox) return;
    const current = ++counts.current;
    void getResource<{ unread: number }>(workspace, "notification-inbox-count", "1")
      .then((data) => {
        if (current === counts.current) {
          setCountError(false);
          setUnread(data.unread);
        }
      })
      .catch((cause) => {
        if (current !== counts.current) return;
        if (cause instanceof ApiError && [403, 404].includes(cause.status)) forbidden();
        else {
          setUnread(undefined);
          setCountError(true);
        }
      });
  }, [inbox, workspace, forbidden]);
  useEffect(() => {
    count();
    const resume = () => {
      if (document.visibilityState === "visible") {
        setDetail(undefined);
        generation.current++;
        setLoading(false);
        reload();
      }
    };
    window.addEventListener("online", resume);
    document.addEventListener("visibilitychange", resume);
    return () => {
      generation.current++;
      counts.current++;
      window.removeEventListener("online", resume);
      document.removeEventListener("visibilitychange", resume);
    };
  }, [reload, count]);
  function failed(cause: unknown) {
    if (cause instanceof ApiError) {
      if (cause.status === 403) {
        forbidden();
        return;
      }
      if (cause.status === 404) {
        setDetail(undefined);
        setError(message("expired"));
        reload();
        return;
      }
      if (cause.status === 503) {
        setError(push("unavailable"));
        return;
      }
    }
    setError(t("form.operationFailed"));
  }
  async function mark(ids?: string[]) {
    if (busy) return;
    const body = ids ? readRequest(ids) : { all: true };
    setBusy(true);
    setError("");
    try {
      const data = await api<{ unread: number }>(base(workspace, "notification-inbox-reads"), {
        method: "POST",
        body: JSON.stringify(body),
      });
      counts.current++;
      setUnread(data.unread);
      setCountError(false);
      reload();
    } catch (cause) {
      failed(cause);
    } finally {
      setBusy(false);
    }
  }
  async function open(row: Item) {
    if (loading || busy) return;
    const current = ++generation.current;
    setDetail(undefined);
    setLoading(true);
    setError("");
    try {
      const data = await getResource<Mail | Delivery>(workspace, resource, row.id);
      if (current !== generation.current) return;
      setDetail(data);
      if (inbox && "read_at" in data && data.read_at === null && kinds.includes(data.kind)) await mark([data.id]);
    } catch (cause) {
      if (current === generation.current) failed(cause);
    } finally {
      if (current === generation.current) setLoading(false);
    }
  }
  async function remove(row: Mail) {
    if (busy || !window.confirm(message("confirmDelete"))) return;
    setBusy(true);
    setError("");
    try {
      await deleteResource(workspace, resource, row.id);
      setDetail(undefined);
      reload();
    } catch (cause) {
      failed(cause);
    } finally {
      setBusy(false);
    }
  }
  const close = () => {
    generation.current++;
    setLoading(false);
    setDetail(undefined);
    setPreferences(false);
  };
  const feedback = error && (
    <p role="alert">
      {error}{" "}
      <Button
        variant="outline"
        onClick={() => {
          setError("");
          reload();
        }}
      >
        {t("common.retry")}
      </Button>
    </p>
  );
  if (denied) return <p role="alert">{t("shell.forbidden")}</p>;
  const refresh = phone && (
    <Button variant="outline" disabled={busy || loading} onClick={reload}>
      {t("common.refresh")}
    </Button>
  );
  const common = {
    resource,
    toolbar: { create: false, content: { render: () => refresh } },
    rowKey: (row: Item) => row.id,
    onRowClick: open,
    ...(phone
      ? {
          summary: ({ total, page_size }: { total: number; page_size: number }) => (
            <PhonePages total={total} size={page_size} />
          ),
        }
      : {}),
  };
  const columns = notificationColumns(date);
  const inboxConfig: ListConfig<Mail> = {
    ...common,
    ...columns.inbox,
    actions: [
      {
        label: message("markRead"),
        when: (r) => r.read_at === null && kinds.includes(r.kind),
        disabled: () => busy || loading,
        action: (r) => mark([r.id]),
      },
      {
        label: t("common.delete"),
        kind: "delete",
        when: (r) => kinds.includes(r.kind),
        disabled: () => busy || loading,
        action: remove,
      },
    ],
    bulk: [{ label: message("markRead"), action: mark }],
    toolbar: {
      create: false,
      content: {
        render: () => (
          <>
            {refresh}
            <span role="status" className="text-sm">
              {message("unread")} · {unread ?? "—"}
            </span>
            <Button
              variant="outline"
              disabled={busy || loading || !unread}
              onClick={() => {
                if (window.confirm(message("confirmReadAll"))) void mark();
              }}
            >
              {message("readAll")}
            </Button>
            <Button variant="outline" disabled={busy || loading} onClick={() => setPreferences(true)}>
              {message("preferences")}
            </Button>
          </>
        ),
      },
    },
  };
  const deliveryConfig: ListConfig<Delivery> = { ...common, ...columns.deliveries };
  const split = desktop && inbox && !preferences;
  const title = preferences ? message("preferences") : inbox ? message("inbox") : message("attempts");
  const contents = (
    <>
      <div className="mb-4 flex flex-wrap items-center justify-between gap-2">
        <h2 className="text-lg font-semibold">{title}</h2>
        <Button variant="outline" onClick={close}>
          {t("common.close")}
        </Button>
      </div>
      {preferences ? (
        <InboxPreferences workspace={workspace} close={close} forbidden={forbidden} />
      ) : (
        detail &&
        ("title" in detail ? (
          <article className="space-y-3">
            <h3 className="font-semibold">{detail.title}</h3>
            <p>{date(detail.created_at)}</p>
            <p>{detail.body}</p>
            {kinds.includes(detail.kind) && (
              <Button variant="destructive" disabled={busy} onClick={() => void remove(detail)}>
                {t("common.delete")}
              </Button>
            )}
          </article>
        ) : (
          <article className="space-y-3">
            <h3>
              {providerName(detail.provider)} · {kindLabel(detail.kind)}
            </h3>
            <p>
              ID {detail.id} · {message("id")} {detail.notification_id}
            </p>
            <p>
              {deliveryLabel(detail.state)} · {deliveryCode(detail.last_code)}
            </p>
            <p>
              {t("notifications:created_at")} · {date(detail.created_at)}
            </p>
            <p>
              {message("sentAt")} · {date(detail.sent_at)}
            </p>
            <p>
              {message("attempts")} · {detail.attempts}
            </p>
            <ol className="space-y-2">
              {detail.history.map((a) => (
                <li key={a.attempt_no} className="rounded-lg border p-3">
                  <p>
                    #{a.attempt_no} · {deliveryLabel(a.outcome)} · {deliveryCode(a.reason_code)}
                  </p>
                  <p>
                    HTTP {a.http_status ?? "—"} · {a.duration_ms == null ? "—" : a.duration_ms + " ms"}
                  </p>
                  <p>
                    {date(a.started_at)} → {date(a.finished_at)}
                  </p>
                </li>
              ))}
            </ol>
          </article>
        ))
      )}
      {feedback}
    </>
  );
  return (
    <div className="notification-center flex min-h-0 min-w-0 flex-1 gap-3">
      <div className="flex min-h-0 min-w-0 flex-1 flex-col">
        {!detail && feedback}
        {countError && <Button onClick={count}>{t("common.retry")}</Button>}
        {loading && !detail && <span role="status">{t("common.loading")}</span>}
        {inbox && machineAlerts && <MachineJoinAlerts revision={revision} timezone={timezone} />}
        {inbox ? (
          <ResourceTable
            config={inboxConfig}
            workspace={workspace}
            permissions={permissions}
            refreshKey={revision}
            onLoaded={count}
          />
        ) : (
          <ResourceTable
            config={deliveryConfig}
            workspace={workspace}
            permissions={permissions}
            refreshKey={revision}
          />
        )}
      </div>
      {detail && split ? (
        <aside className="w-1/3 min-w-0 overflow-auto rounded-xl border p-4">{contents}</aside>
      ) : (
        <Dialog.Root
          open={!!detail || preferences}
          onOpenChange={(value) => {
            if (!value) close();
          }}
        >
          <Dialog.Portal>
            <Dialog.Overlay className="fixed inset-0 z-50 bg-black/40" />
            <Dialog.Content
              aria-describedby={undefined}
              className="notification-panel fixed inset-y-0 right-0 z-50 w-full overflow-y-auto bg-background p-4 shadow-xl min-[1200px]:max-w-xl"
            >
              <Dialog.Title className="sr-only">{title}</Dialog.Title>
              {contents}
            </Dialog.Content>
          </Dialog.Portal>
        </Dialog.Root>
      )}
    </div>
  );
}
