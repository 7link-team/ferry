import { useEffect, useState, useMemo } from "react";
import { ResourceForm } from "../resources/ResourceForm";
import { ApiError, api } from "../../shared/api/api";
import { base } from "../../shared/api/resource";
import { commonText as t } from "../../shared/i18n/i18n";
import { categories, inboxPreferencesConfig } from "../../features/notifications/notification-center-config";
import { Button } from "../../shared/ui/button";

type Preferences = { version: number; categories: string[] };

export function InboxPreferences({
  workspace,
  close,
  forbidden,
}: {
  workspace: string;
  close: () => void;
  forbidden: () => void;
}) {
  const path = base(workspace, "notification-preferences") + "/1";
  const [initial, setInitial] = useState<Preferences>();
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [revision, setRevision] = useState(0);
  const [conflict, setConflict] = useState(false);
  useEffect(() => {
    const controller = new AbortController();
    api<Preferences>(path, { signal: controller.signal })
      .then((data) => {
        if (!data.categories.every((category) => categories.includes(category))) throw new Error();
        setInitial(data);
      })
      .catch((cause) => {
        if (controller.signal.aborted) return;
        if (cause instanceof ApiError && cause.status === 403) forbidden();
        else setError(t("form.operationFailed"));
      });
    return () => controller.abort();
  }, [path, revision, forbidden]);
  const config = useMemo(() => inboxPreferencesConfig(initial?.categories ?? []), [initial]);
  if (error && (!initial || conflict))
    return (
      <div role="alert">
        {error}{" "}
        <Button
          onClick={() => {
            setError("");
            setConflict(false);
            setInitial(undefined);
            setRevision((x) => x + 1);
          }}
        >
          {t("app.reload")}
        </Button>
      </div>
    );
  if (!initial) return <p role="status">{t("common.loading")}</p>;
  // The personal singleton uses PUT. Capture before ResourceForm's default PATCH.
  return (
    <fieldset
      data-inbox-preferences
      disabled={busy}
      className="min-w-0"
      onSubmitCapture={async (event) => {
        event.preventDefault();
        event.stopPropagation();
        if (busy) return;
        const selected = new FormData(event.target as HTMLFormElement).getAll("categories");
        setBusy(true);
        setError("");
        try {
          await api<Preferences>(path, {
            method: "PUT",
            body: JSON.stringify({ version: initial.version, categories: selected }),
          });
          close();
        } catch (cause) {
          if (cause instanceof ApiError && cause.status === 403) {
            forbidden();
            return;
          }
          const stale = cause instanceof ApiError && cause.status === 409;
          setConflict(stale);
          setError(stale ? t("form.refreshRetry") : t("form.operationFailed"));
        } finally {
          setBusy(false);
        }
      }}
    >
      {error && <p role="alert">{error}</p>}
      <ResourceForm
        workspace={workspace}
        config={config}
        permissions={new Set(["notification-preferences.update"])}
        editInPlace
        onCancel={close}
        showHeading={false}
      />
    </fieldset>
  );
}
