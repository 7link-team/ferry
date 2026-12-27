import { useState } from "react";
import { Dialog } from "radix-ui";
import { api } from "../shared/api/api";
import type { Envelope } from "../shared/api/resource";
import type { ListConfig } from "../shared/resources/types";
import { Button } from "../shared/ui/button";
import { Input } from "../shared/ui/input";
import { usePhone } from "../shared/ui/use-phone";
import { ResourceTable } from "./resources/ResourceTable";
import { CommandDetails, CommandText, ConfirmationForm, machinesRoute, overviewRoute, reauthenticate, SystemLink, SystemLoading, systemText as t, useSystemRecord } from "./FerrySystemControls";
import { overviewEndpoint, type MachineHealth, type OverviewData } from "./ferry-system-data";
import { navigate, type Route } from "./router";

type Person = { id: string; name: string };
type Dependency = { id: string; kind: string; name?: string };
type Machine = {
  id: string; name: string; state: string; role: string;
  protected?: boolean | null;
  can_replace?: boolean;
  database_role?: "primary" | "copy" | null;
  health?: MachineHealth | null;
  telemetry?: { version?: string; installation?: string };
  share?: { workspace_id: string; workspace_name?: string; controllers?: Person[] };
};
type JoinCredential = { credential_id: string; secret: string; addresses: string[] };
type Progress = { stage: string; machine_id?: string; name?: string };
type Way = "service" | "docker" | "compose" | "stack";
const path = "/platform/machines";
const permission = new Set<string>();
const detailRoute = (id: string, mode: "view" | "edit" = "view") => ({ ...machinesRoute, id, mode });
const quote = (value: string) => "'" + value.replaceAll("'", "'\"'\"'") + "'";

const installNames: Record<string, string> = { docker: "Docker", compose: "Compose", stack: "Stack", container: "Docker" };
const wayName = (way?: string) => way === "service" ? t("service") : installNames[way ?? ""] ?? "—";
const gib = (bytes: number) => `${(bytes / 1024 ** 3).toLocaleString(undefined, { maximumFractionDigits: 1 })} GiB`;
function disk(row: Machine) {
  const filesystems = Object.values(row.health?.disks ?? {}).filter(space => space.total > 0);
  const lowest = filesystems.sort((left, right) => left.available / left.total - right.available / right.total)[0];
  return lowest ? `${gib(lowest.available)} / ${gib(lowest.total)}` : "—";
}
const databaseRole = (row: Machine) => row.database_role ? t(`database.${row.database_role}`) : "—";

function machineCommand(machine: Machine, action: "pause" | "uninstall") {
  const way = machine.telemetry?.installation;
  if (!way) return undefined;
  if (way === "service") return `sudo /var/lib/ferry-cluster/ferry-runner-service cluster ${action}`;
  if (action === "pause") return "sudo docker exec ferry-node ferry cluster pause";
  return `image=$(sudo docker inspect --format '{{.Config.Image}}' ferry-node) &&
sudo docker stop ferry-node &&
sudo docker run --rm --network host -v /var/run/docker.sock:/var/run/docker.sock -v /var/lib/ferry-cluster:/var/lib/ferry-cluster "$image" cluster uninstall &&
sudo docker rm ferry-node`;
}

function apiCommand(endpoint: string, payload: Record<string, unknown>) {
  return `curl --fail-with-body -X POST "$FERRY_URL/api${endpoint}" -H "Cookie: $FERRY_COOKIE" -H 'X-Ferry-Request: 1' -H "X-Ferry-Reauth: $FERRY_REAUTH" -H 'Content-Type: application/json' --data ${quote(JSON.stringify(payload))}`;
}

export function joinCommand(credential: JoinCredential, way: Way, image: string, first: string, target: string, replace?: string) {
  const send = `printf '%s\\n' ${quote(credential.secret)}`;
  const addresses = quote(credential.addresses.join(","));
  const action = replace ? `replace ${quote(replace)}` : "start";
  const argumentsForFile = `cluster ${action} --join ${addresses} --token /var/lib/ferry-cluster/join.token`;
  if (way === "service") return `${send} | sudo ./ferry-runner cluster ${action} --join ${addresses} --token -`;
  if (way === "stack") {
    const secret = `ferry-join-${credential.credential_id}`;
    const joinLine = `printf '%s\\n' ${quote(`${target} ${credential.secret}`)}`;
    return `${joinLine} | sudo docker secret create ${quote(secret)} - && sudo docker run --rm ${quote(image)} cluster swarm-installer --image ${quote(image)} --join ${addresses} --first ${quote(first)} --secret ${quote(secret)}${replace ? ` --replace ${quote(replace)}` : ""} > ferry-installer.yml && sudo docker stack deploy -c ferry-installer.yml ferry-install`;
  }
  const stage = `sudo install -d -m 0700 /var/lib/ferry-cluster && ${send} | sudo sh -c 'umask 077; cat > /var/lib/ferry-cluster/join.token' &&`;
  if (way === "docker") {
    return `${stage}
sudo docker run -d --name ferry-node --network host --restart unless-stopped --stop-timeout 120 --log-driver json-file --log-opt max-size=10m --log-opt max-file=3 -e FERRY_CLUSTER_INSTALLATION=docker -v /var/run/docker.sock:/var/run/docker.sock -v /var/lib/ferry-cluster:/var/lib/ferry-cluster ${quote(image)} ${argumentsForFile}`;
  }
  return `${stage}
sudo tee ferry-node.yml >/dev/null <<'FERRY_COMPOSE'
services:
  node:
    image: ${JSON.stringify(image)}
    container_name: ferry-node
    network_mode: host
    restart: unless-stopped
    stop_grace_period: 120s
    environment:
      FERRY_CLUSTER_INSTALLATION: compose
    logging:
      driver: json-file
      options:
        max-size: 10m
        max-file: "3"
    volumes:
      - /var/run/docker.sock:/var/run/docker.sock
      - /var/lib/ferry-cluster:/var/lib/ferry-cluster
    command: ${JSON.stringify(["cluster", ...(replace ? ["replace", replace] : ["start"]), "--join", credential.addresses.join(","), "--token", "/var/lib/ferry-cluster/join.token"])}
FERRY_COMPOSE
sudo docker compose -f ferry-node.yml up -d`;
}

function AddMachine({ replace }: { replace?: string }) {
  const [credential, setCredential] = useState<JoinCredential>();
  const [configuration, setConfiguration] = useState<{ way: Way; image: string; first: string; target: string }>();
  const [way, setWay] = useState<Way>("service");
  const progress = useSystemRecord<Progress>(credential ? `/platform/machine-join-credentials/${credential.credential_id}` : undefined, 2000);
  return <section className="w-full max-w-2xl space-y-4 pb-4">
    {!replace && <h1 className="text-lg font-semibold">{t("add")}</h1>}
    {credential && configuration ? <>
      {configuration.way === "service" && <p>{t("servicePrerequisite")}</p>}
      <CommandText command={joinCommand(credential, configuration.way, configuration.image, configuration.first, configuration.target, replace)} />
      <p role="status" className="break-all">{progress.value?.name && `${progress.value.name} · `}{t(progress.value?.stage ?? "waiting")}</p>
      {progress.error && <p role="status">{progress.error}</p>}
      {progress.value?.machine_id && <SystemLink route={detailRoute(progress.value.machine_id)}>{t("details")}</SystemLink>}
      {progress.value?.stage === "expired" && <Button type="button" onClick={() => setCredential(undefined)}>{t("newCommand")}</Button>}
    </> : <ConfirmationForm label={t("newCommand")} onSubmit={async data => {
      const image = String(data.get("image") ?? "").trim();
      const first = String(data.get("first") ?? "").trim();
      const target = String(data.get("target") ?? "").trim();
      if (way === "stack" && (first === target || !target || !first)) throw new Error(t("failed"));
      const headers = await reauthenticate("join_credential", data);
      const credential = await api<JoinCredential>("/platform/machine-join-credentials", { method: "POST", headers,
        ...(replace && { body: JSON.stringify({ replace }) }) });
      setConfiguration({ way, image, first, target });
      setCredential(credential);
    }}>
      <label className="block space-y-1"><span>{t("installation")}</span>
        <select className="block min-h-11 w-full rounded border bg-background p-2" value={way} onChange={event => setWay(event.target.value as Way)}>
          {(["service", "docker", "compose", "stack"] as const).map(way => <option key={way} value={way}>{wayName(way)}</option>)}
        </select></label>
      {way !== "service" && <label className="block space-y-1">{t("registry")}<Input name="image" maxLength={255} required /></label>}
      {way === "stack" && <>
        <label className="block space-y-1">{t("firstMachine")}<Input name="first" pattern="[A-Za-z0-9.-]+" required /></label>
        <label className="block space-y-1">{t("joiningMachine")}<Input name="target" pattern="[A-Za-z0-9.-]+" required /></label>
      </>}
      <CommandDetails command={replace ? `ferry cluster token --replace ${quote(replace)}` : "ferry cluster token"} />
    </ConfirmationForm>}
    {!replace && <SystemLink route={machinesRoute}>{t("machines")}</SystemLink>}
  </section>;
}

type MachineAction = "share" | "unshare" | "remove";
const actions = { share: "share_machine", unshare: "unshare_machine", remove: "remove_machine" };
const dependencyRoutes: Record<string, Pick<Route, "group" | "item">> = {
  "host-group": { group: "ops", item: "host-groups" },
  tag: { group: "ops", item: "tags" },
  workflow: { group: "workflow", item: "workflows" },
  deployment: { group: "deploy", item: "apps" },
  pipeline: { group: "workflow", item: "pipelines" },
  "repository-checkout": { group: "workflow", item: "pipelines" },
  "cron-job": { group: "ops", item: "cron-jobs" },
  agent: { group: "ops", item: "ai-agents" },
  preview: { group: "ops", item: "holes" },
};

function MachineConfirmation({ action, machine, onDone }: { action: MachineAction; machine: Machine; onDone: () => void }) {
  const [workspace, setWorkspace] = useState("");
  const [page, setPage] = useState(1);
  const endpoint = `${path}/${machine.id}/${action}`;
  const workspaces = useSystemRecord<{ items: Person[]; total: number }>(action === "share" ? `/platform/workspaces?page_size=100&page=${page}` : undefined);
  const controllers = useSystemRecord<{ items: Person[] }>(workspace ? `/platform/workspaces/${workspace}/machine-controllers` : undefined);
  const impact = useSystemRecord<{ files_lost: number; files_need_copies?: number; database: boolean; connected: boolean }>(action === "remove" ? endpoint : undefined);
  const dependencies = useSystemRecord<{ dependencies: Dependency[] }>(action === "unshare" ? endpoint : undefined);
  if (action === "unshare" && !dependencies.value) return <SystemLoading error={dependencies.error} />;
  if (action === "remove" && !impact.value) return <SystemLoading error={impact.error} />;
  const lost = impact.value?.files_lost ?? 0;
  const short = impact.value?.files_need_copies ?? 0;
  const confirmLoss = lost > 0 || (short > 0 && !impact.value?.connected);
  const command = action === "remove" ? `ferry cluster remove ${quote(machine.id)}${confirmLoss ? ` --confirm-lost ${lost}` : ""}`
    : apiCommand(endpoint, action === "share" ? { workspace_id: workspace, confirm_name: machine.name } : { confirm: false });
  const blocked = (action === "unshare" && (dependencies.value?.dependencies.length ?? 0) > 0)
    || (action === "remove" && (impact.value?.database || (lost > 0 && impact.value?.connected)));
  return <div className="min-w-0 space-y-3">
    {action === "unshare" && <>
      <p>{t("unshareWarning")}</p>
      {(dependencies.value?.dependencies.length ?? 0) > 0 && <>
        <p>{t("dependencies")}</p>
        <ul>{dependencies.value?.dependencies.map(item => {
          const target = dependencyRoutes[item.kind];
          return <li key={`${item.kind}/${item.id}`}>
            {target && machine.share && item.name
              ? <SystemLink route={{ ...target, workspace: machine.share.workspace_id, id: item.id, mode: "view" }}>{item.name}</SystemLink>
              : item.name ?? t("dependencies")}
          </li>;
        })}</ul>
      </>}
    </>}
    {action === "remove" && <p>{impact.value?.database ? t("condition.switch") : t("loss", { count: lost })}</p>}
    {action === "remove" && short > 0 && <p>{t("filesCount", { count: short })}</p>}
    {action === "remove" && lost > 0 && impact.value?.connected && <p>{t("removeConnected")}</p>}
    {!blocked && <ConfirmationForm label={t(action)} onSubmit={async data => {
      if (action === "share" && (!workspace || !controllers.value || data.get("name") !== machine.name)) throw new Error(t("confirmName"));
      if (action === "remove" && confirmLoss && (data.get("name") !== machine.name || data.get("lost") !== String(lost))) throw new Error(t("confirmLoss"));
      const headers = await reauthenticate(actions[action], data, machine.id);
      const body = action === "share" ? { workspace_id: workspace, confirm_name: data.get("name") }
        : action === "unshare" ? { confirm: false }
        : { confirm_name: data.get("name"), confirm_lost: confirmLoss ? lost : null };
      await api(endpoint, { method: "POST", headers, body: JSON.stringify(body) });
      onDone();
    }}>
      {action === "share" && <>
        <label className="block space-y-1">{t("workspace")}
          <select className="block min-h-11 w-full rounded border bg-background p-2" required value={workspace} onChange={event => setWorkspace(event.target.value)}>
            <option value="">—</option>{workspaces.value?.items.map(item => <option key={item.id} value={item.id}>{item.name}</option>)}
          </select></label>
        {!workspaces.value && <SystemLoading error={workspaces.error} />}
        {(page > 1 || (workspaces.value?.total ?? 0) > 100) && <div className="flex flex-wrap gap-2">
          <Button type="button" variant="outline" className="min-h-11" disabled={page <= 1} onClick={() => { setPage(page - 1); setWorkspace(""); }}>{t("previousPage")}</Button>
          <Button type="button" variant="outline" className="min-h-11" disabled={(workspaces.value?.total ?? 0) <= page * 100} onClick={() => { setPage(page + 1); setWorkspace(""); }}>{t("nextPage")}</Button>
        </div>}
        <p className="rounded-md bg-muted p-3">{t("warning")}</p>
        {workspace && <section aria-label={t("controllers")}><h3 className="font-medium">{t("controllers")}</h3>
          {controllers.value ? <ul>{controllers.value.items.map(person => <li key={person.id}>{person.name}</li>)}</ul> : <SystemLoading error={controllers.error} />}
        </section>}
      </>}
      {(action === "share" || confirmLoss) && <label className="block space-y-1">{t("confirmName")}<Input name="name" required /></label>}
      {action === "remove" && confirmLoss && <label className="block space-y-1">{t("confirmLoss")}<Input name="lost" inputMode="numeric" required /></label>}
    </ConfirmationForm>}
    <details><summary className="min-h-11 cursor-pointer py-2">{t("showCommand")}</summary><CommandText command={command} /></details>
  </div>;
}

function MachineDetail({ id, editing }: { id: string; editing: boolean }) {
  const [revision, setRevision] = useState(0);
  const [action, setAction] = useState<MachineAction>();
  const [replacing, setReplacing] = useState(false);
  const machine = useSystemRecord<Machine>(`${path}/${id}`, 5000, revision);
  const overview = useSystemRecord<OverviewData>(overviewEndpoint, 5000, undefined, false);
  if (!machine.value) return <SystemLoading error={machine.error} retry={() => setRevision(value => value + 1)} />;
  const row = machine.value;
  const status = overview.value?.machines.find(machine => machine.id === id);
  const verdict = status?.verdict.level ?? "grey";
  const health = row.health ?? status?.health;
  const filesystems = Object.entries(health?.disks ?? {});
  const pause = machineCommand(row, "pause");
  const uninstall = machineCommand(row, "uninstall");
  const canReplace = row.can_replace === true;
  return <section className="w-full max-w-3xl space-y-4 break-words pb-4">
    <SystemLink route={machinesRoute}>{t("machines")}</SystemLink>
    <h1 className="text-xl font-semibold">{row.name}</h1>
    <dl className="grid gap-3 sm:grid-cols-2">
      {[[t("state"), t(row.state)], [t("version"), row.telemetry?.version ?? "—"],
        [t("database.title"), databaseRole(row)],
        [t("clock"), health?.clock_offset_ms == null ? "—" : t("clockOffset", { offset: (health.clock_offset_ms / 1000).toLocaleString(undefined, { maximumFractionDigits: 3 }) })],
        [t("installation"), wayName(row.telemetry?.installation)], [t("sharedWith"), row.share?.workspace_name ?? "—"],
        [t("ifFails"), t(`level.${verdict}`)]].map(([key, value]) => <div className="min-w-0 rounded-md border p-3" key={key}>
          <dt className="text-sm text-muted-foreground">{key}</dt><dd>{value}</dd>
        </div>)}
    </dl>
    <section className="space-y-2" data-machine-disks>
      <h2 className="font-semibold">{t("diskFilesystems")}</h2>
      {filesystems.length > 0 ? <dl className="grid gap-2 sm:grid-cols-2">
        {filesystems.map(([filesystem, space]) => {
          if (!space) return null;
          const freePercent = space.total > 0 ? space.available / space.total * 100 : null;
          return <div key={filesystem} className="min-w-0 rounded-md border p-3">
            <dt>{t(`filesystem.${filesystem}`)}</dt>
            <dd>{gib(space.available)} / {gib(space.total)}</dd>
            {freePercent != null && freePercent < 15 && <dd>{t(freePercent < 10 ? "diskBlocked" : "diskLow")}</dd>}
          </div>;
        })}
      </dl> : <p>—</p>}
    </section>
    {row.share?.controllers && <ul aria-label={t("controllers")}>{row.share.controllers.map(person => <li key={person.id}>{person.name}</li>)}</ul>}
    <div className="flex flex-wrap items-center gap-2">
      {row.state !== "removed" && <>
        {row.share ? <Button variant="outline" className="min-h-11" onClick={() => setAction("unshare")}>{t("unshare")}</Button>
          : <SystemLink route={detailRoute(id, "edit")}>{t("share")}</SystemLink>}
        <Button variant="outline" className="min-h-11" onClick={() => setAction("remove")}>{t("remove")}</Button>
      </>}
      {canReplace && <Button variant="outline" className="min-h-11 whitespace-normal" aria-expanded={replacing}
        onClick={() => setReplacing(value => !value)}>{t("replace")}</Button>}
    </div>
    {replacing && canReplace && <section className="min-w-0 space-y-3 rounded-md border p-4" data-machine-replacement>
      <h2 className="font-semibold">{t("replace")}</h2>
      {row.protected ? <ol className="list-decimal space-y-1 ps-5">
        <li><SystemLink route={{ ...machinesRoute, mode: "new" }}>{t("replacement.join")}</SystemLink></li>
        <li>{t("replacement.wait")} <SystemLink route={machinesRoute}>{t("machines")}</SystemLink>
          {row.database_role === "primary" && <div><SystemLink route={overviewRoute}>{t("protection.switch")}</SystemLink></div>}
        </li>
        <li>{row.state === "removed" ? t("removed")
          : <Button variant="outline" className="min-h-11 whitespace-normal" onClick={() => setAction("remove")}>{t("remove")}</Button>}</li>
      </ol> : <AddMachine replace={id} />}
    </section>}
    <details><summary className="min-h-11 cursor-pointer py-2">{t("addressChange")}</summary>
      <div className="space-y-3">
        <CommandText command={'ferry cluster set-address --private-ip "$FERRY_PRIVATE_IP"'} />
        <CommandText command={'ferry cluster set-domain --domain "$FERRY_DOMAIN"'} />
        <p>{t("addressOffline")}</p>
        <CommandText command={'ferry cluster set-address --offline "$FERRY_ADDRESS_MAP" --recovery "$FERRY_RECOVERY_FILE"'} />
      </div>
    </details>
    {pause && uninstall && <details><summary className="min-h-11 cursor-pointer py-2">{t("stop")} / {t("uninstall")}</summary>
      <CommandText command={pause} /><div className="mt-3"><CommandText command={uninstall} /></div>
    </details>}
    {editing && row.state !== "removed" && !row.share && <section className="space-y-3 rounded-md border p-4">
      <h2 className="font-semibold">{t("share")}</h2>
      <MachineConfirmation action="share" machine={row} onDone={() => navigate(detailRoute(id), {})} />
    </section>}
    <Dialog.Root open={!!action} onOpenChange={open => { if (!open) setAction(undefined); }}>
      <Dialog.Portal><Dialog.Overlay className="fixed inset-0 z-50 bg-black/40" />
        <Dialog.Content className="dialog-shell fixed left-1/2 top-1/2 z-50 max-h-[85dvh] w-[min(36rem,calc(100vw-2rem))] -translate-x-1/2 -translate-y-1/2 overflow-auto rounded-lg border bg-background p-4 shadow-lg">
          <Dialog.Title className="font-semibold">{action && t(action)}</Dialog.Title>
          <Dialog.Description className="mb-3 break-all text-sm text-muted-foreground">{row.name}</Dialog.Description>
          {action && <MachineConfirmation key={action} action={action} machine={row} onDone={() => {
            setAction(undefined);
            if (action === "remove") navigate(machinesRoute, {});
            else setRevision(value => value + 1);
          }} />}
          <Dialog.Close asChild><Button variant="outline" className="mt-3 min-h-11">{t("cancel")}</Button></Dialog.Close>
        </Dialog.Content>
      </Dialog.Portal>
    </Dialog.Root>
  </section>;
}

function MachineList() {
  const overview = useSystemRecord<OverviewData>(overviewEndpoint, 5000, undefined, false);
  const phone = usePhone();
  const config: ListConfig<Machine> = {
    resource: machinesRoute.item, endpoint: path, rowKey: row => row.id, defaultRefresh: 5,
    onRowClick: row => navigate(detailRoute(row.id), {}),
    toolbar: { content: { render: () => <SystemLink route={{ ...machinesRoute, mode: "new" }}>{t("add")}</SystemLink> } },
    summary: (data: Envelope<Machine> & { removed?: Pick<Machine, "id" | "name">[] }) => !!data.removed?.length &&
      <details className="min-w-0" data-removed-machines>
        <summary className="min-h-11 cursor-pointer py-2">{t("removedMachines")}</summary>
        <ul className="max-h-40 overflow-y-auto break-words [overflow-wrap:anywhere]">
          {data.removed.map(row => <li key={row.id}><SystemLink route={detailRoute(row.id)}>{row.name}</SystemLink></li>)}
        </ul>
      </details>,
    columns: [
      { key: "name", label: t("name"), sortable: true, render: row => phone ? row.name : <SystemLink route={detailRoute(row.id)}>{row.name}</SystemLink> },
      { key: "state", label: t("state"), render: row => t(row.state) },
      { key: "failure", label: t("ifFails"), render: row => <span className="whitespace-normal">{t(`level.${overview.value?.machines.find(machine => machine.id === row.id)?.verdict.level ?? "grey"}`)}</span> },
      { key: "version", label: t("version"), render: row => row.telemetry?.version ?? "—" },
      { key: "database_role", label: t("database.title"), render: databaseRole },
      { key: "disk", label: t("disk"), render: disk },
      { key: "share", label: t("sharedWith"), render: row => row.share?.workspace_name ?? "—" },
    ],
  };
  return <ResourceTable config={config} workspace="_platform" permissions={permission} />;
}

export function FerrySystemMachines({ mode, machineId }: { mode: Route["mode"]; machineId?: string | undefined }) {
  return mode === "new" ? <AddMachine /> : machineId ? <MachineDetail id={machineId} editing={mode === "edit"} /> : <MachineList />;
}
