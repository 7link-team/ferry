import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { errorText } from "../../../shared/api/api";
import { Button } from "../../../shared/ui/button";
import { InlineAlert, RetryButton } from "../../../shared/ui/inline-alert";
import { LoadingSkeleton } from "../../../shared/ui/loading-skeleton";
import { ct } from "../types";
import { Field, Panel, Select, SubmitForm } from "./GoalFormControls";
import { goalsApi, type Team, type TeamMember } from "./api";

const t = (key: string) => ct(`okr.${key}`);
const option = (value: string) => ({ value, label: t(value) });
const teamsPath = "/okr-teams";
type Api = ReturnType<typeof goalsApi>;
type Person = { id: string; name: string };

export function OkrTeamsSettings({ workspace, me, canListPeople }: { workspace: string; me: string; canListPeople: boolean }) {
  const api = useMemo(() => goalsApi(workspace), [workspace]);
  const [teams, setTeams] = useState<Team[]>();
  const [people, setPeople] = useState<Person[]>([]);
  const [error, setError] = useState("");
  const changed = useCallback(async () => {
    try { setTeams(await api.list<Team>(teamsPath)); setError(""); }
    catch (failure) { setError(errorText(failure)); }
  }, [api]);
  useEffect(() => { void changed(); }, [changed]);
  useEffect(() => {
    if (!canListPeople) return;
    let live = true;
    void api.get<{ items: (Person & { kind: string })[] }>("/work-items-assignees")
      .then(reply => { if (live) setPeople(reply.items.filter(person => person.kind === "user")); }, () => {});
    return () => { live = false; };
  }, [api, canListPeople]);
  const owners = people.some(person => person.id === me) ? people : [{ id: me, name: ct("me") }, ...people];
  return <div className="min-w-0 space-y-4">
    {error && <InlineAlert action={<RetryButton onClick={() => void changed()} />}>{error}</InlineAlert>}
    {teams ? <TeamsView api={api} teams={teams} people={owners} changed={changed} /> : !error && <LoadingSkeleton />}
  </div>;
}

function TeamsView({ api, teams, people, changed }: { api: Api; teams: Team[]; people: Person[]; changed: () => void }) {
  const [selected, setSelected] = useState("");
  const [roster, setRoster] = useState<TeamMember[]>();
  const [version, setVersion] = useState(0);
  const [error, setError] = useState("");
  const selection = useRef(0);
  const team = teams.find(row => row.id === selected);
  const edit = (id: string) => {
    const request = ++selection.current;
    setSelected(id);
    setRoster(undefined);
    setError("");
    if (id && id !== "new") void api.get<{ items: TeamMember[]; version: number }>(`${teamsPath}/${id}/members`)
      .then(reply => { if (request === selection.current) { setRoster(reply.items); setVersion(reply.version); } }, failure => { if (request === selection.current) setError(errorText(failure)); });
  };
  return <div className="space-y-4">
    <div className="flex flex-wrap items-start justify-between gap-3">
      <p className="min-w-0 flex-1 text-sm text-muted-foreground">{t("teamsHelp")}</p>
      <Button className="min-h-11" onClick={() => edit("new")}>{t("newTeam")}</Button>
    </div>
    {error && <InlineAlert>{error}</InlineAlert>}
    {teams.length ? <ul className="divide-y rounded-lg border bg-card">{teams.map(row => <li key={row.id}>
      <button type="button" onClick={() => edit(row.id)} className="flex min-h-11 w-full min-w-0 flex-wrap items-center justify-between gap-2 px-4 py-3 text-left hover:bg-muted/50">
        <span className="min-w-0 break-words font-medium">{row.name}</span>
        <span className="rounded-full border px-2 py-0.5 text-xs text-muted-foreground">{t(row.state)}</span>
      </button>
    </li>)}</ul> : <p className="rounded-lg border p-6 text-center text-sm text-muted-foreground">{t("noTeams")}</p>}
    {(selected === "new" || team) && <Panel title={team?.name ?? t("newTeam")} close={() => edit("")}>
      <div className="space-y-5">
        <SubmitForm submit={async data => {
          const saved = await api.send<Team>(team ? `${teamsPath}/${team.id}` : teamsPath, team ? "PATCH" : "POST",
            { name: data.name, ...(team ? { version: team.version, state: data.state } : {}) });
          changed();
          edit(saved.id);
        }}>
          <Field name="name" label={t("teamName")} value={team?.name} limit={120} required />
          {team && <Select name="state" label={ct("status")} options={["active", "archived"].map(option)} initial={team.state} />}
        </SubmitForm>
        {team?.state === "active" && (roster ? <SubmitForm submit={async () => {
          await api.send(`${teamsPath}/${team.id}/members`, "PUT", { members: roster, version });
          changed();
          edit(team.id);
        }}>
          <h3 className="font-medium sm:col-span-2">{t("members")}</h3>
          {people.map(person => <Select key={person.id} name={person.id} label={person.name}
            options={[{ value: "", label: ct("none") }, ...["member", "manager"].map(option)]}
            value={roster.find(member => member.user_id === person.id)?.team_role ?? ""} onChange={role => {
              const others = roster.filter(member => member.user_id !== person.id);
              setRoster(role ? [...others, { user_id: person.id, team_role: role }] : others);
            }} />)}
        </SubmitForm> : !error && <LoadingSkeleton />)}
      </div>
    </Panel>}
  </div>;
}
