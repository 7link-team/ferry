import kinds from "./fixtures/execution-view/kinds.json";

type CountKind = "command" | "edit" | "read" | "search" | "web" | "mcp" | "platform" | "platform_request"
  | "agent_control" | "other" | "thinking" | "subagent" | "background_command";
type Kind = Exclude<CountKind, "platform_request"> | "approval" | "question";
type State = "waiting" | "running" | "failed" | "unknown" | "not_reported" | "loading" | "finished" | "stopped" | "undecided";
type Group = "background" | "subagents" | "activity";
type Counts = ReadonlyMap<CountKind, number>;

interface Decision {
  tool?: string;
  input?: unknown;
  decision?: boolean | null;
  resolved?: string | null;
  parent_item_id?: string | null;
}

export interface ExecutionEvent {
  sequence: number;
  turn_id: string;
  created_at?: number | null;
  event: {
    type: string;
    item_id?: string | null;
    name?: string | null;
    state?: string | null;
    input?: unknown;
    output?: { text?: string; diff?: string; truncated?: boolean; exit_code?: number | null } | null;
    duration_ms?: number | null;
    parent_item_id?: string | null;
    text?: string | null;
    replace?: boolean;
    steer_id?: string | null;
    request_id?: string | null;
    tool?: string | null;
    allowed?: boolean;
    call?: { tool?: string | null; method?: string | null; path?: string | null } | null;
    result?: unknown;
    tool_kind?: string | null;
    workdir?: string | null;
    background?: { state?: string | null } | boolean | null;
    waiting?: boolean;
    count?: number;
    arguments?: unknown;
  };
}

export interface ExecutionInput {
  turn: { id: string; state: string; decisions?: Readonly<Record<string, Decision | boolean | null>> | null };
  events?: readonly ExecutionEvent[];
  has_more?: boolean;
  nodes?: readonly { id: string; agent_name?: string | null }[];
}

export interface ExecutionStep {
  kind: Kind;
  name: string;
  agent_name: string | null;
  title: string;
  state: State;
  raw_state: string | null;
  sequence: number | null;
  started_at: number | null;
  finished_at: number | null;
  duration_ms: number | null;
  duration_source: "reported" | "measured" | null;
  exit_code: number | null;
  output_sequence: number | null;
  output_truncated: boolean;
  node_id: string | null;
  children: number;
  current: string | null;
  failed_inside: number;
  placeholder: boolean;
  background: boolean;
  decision: boolean | null;
  workdir: string | null;
}

type TextRow = { type: "text"; id: string; sequence: number; text: string };
type SteerRow = { type: "steer"; id: string; sequence: number; text: string; state: string | null };
type StepRow = { type: "step"; id: string; sequence: number | null };
type GroupRow = {
  type: "group"; id: string; group: Group; sequence: number; state: State;
  steps: string[]; pinned: string[]; more_running: number; more_failed: number;
  counts: Counts; failed: number; failed_inside: number; unknown: number;
};
type Failure = { node_id: string; step_id: string };
type Subagent = { node_id: string; parent: string; step: string };

export interface ExecutionView {
  version: 1;
  node_id: string;
  found: boolean;
  partial: boolean;
  rows: readonly (TextRow | SteerRow | StepRow | GroupRow)[];
  steps: ReadonlyMap<string, ExecutionStep>;
  waiting: readonly string[];
  counts: Counts;
  failed: number;
  failed_inside: number;
  unknown: number;
  failed_rows: readonly Failure[];
  failed_more: number;
  elapsed_ms: number | null;
  active: readonly string[];
  subagents: readonly Subagent[];
}

type Body = ExecutionEvent["event"];
type Stamp = { sequence: number; at: number | null };
type TextPart = { sequence: number | null; text: string };
type TextDelta = { sequence: number; text: string; replace: boolean };
type AssistantText = {
  deltas: TextDelta[];
  parts: TextPart[];
  processed: number;
  barriers: number[];
  split: boolean;
};
type Transcript = {
  earliest: number;
  latest: number;
  part: TextPart;
  assistant?: AssistantText;
};
type RawTool = {
  id: string; first: Stamp; last: number; parent: string | null;
  name: string; input: unknown; tool_kind: string | null; workdir: string | null;
  state: string | null; terminal: Stamp | null; duration: number | null;
  exitCode: number | null; outputTruncated: boolean; outputSequence: number | null;
  background: boolean; backgroundStatus: { state: string; stamp: Stamp } | null;
};
type RawRequest = {
  id: string; first: Stamp | null; last: number; parent: string | null;
  approval?: Body;
  call?: Body;
  decision?: { stamp: Stamp; allowed: boolean };
  result?: { stamp: Stamp; body: Body };
  expired?: Stamp;
};
type Log = {
  first: Stamp | null;
  finished: Stamp | null;
    waitingBackgroundCount: number;
  tools: Map<string, RawTool>;
  requests: Map<string, RawRequest>;
  texts: Map<string | null, Map<string, Transcript>>;
  steers: Map<string, { parent: string | null; last: number; row: SteerRow }>;
};

type IndexedStep = {
  id: string; parent: string | null; last: number; terminal: number | null; step: ExecutionStep;
};
type IndexedFailure = Failure & { sequence: number };
type Summary = { counts: Counts; failed: number; failed_inside: number; unknown: number };
type IndexedNode = {
  steps: IndexedStep[];
  breaks: (TextRow | SteerRow)[];
  summary: Summary;
  waiting: string[];
  latestTerminal: IndexedStep | undefined;
  failures: IndexedFailure[];
  failureCount: number;
};
export interface ExecutionIndex {
  readonly root: string;
  readonly partial: boolean;
  readonly names: ReadonlyMap<string, string>;
  readonly nodes: ReadonlyMap<string, IndexedNode>;
  readonly active: readonly string[];
  readonly subagents: readonly Subagent[];
  readonly elapsed: number | null;
  readonly running: boolean;
  readonly backgroundWaiting: boolean;
  readonly runningBackground: number;
}

const activeStates = new Set(["queued", "running", "stopping", "held", "waiting"]);
const order = kinds.count_order as CountKind[];
const byName = new Map<string, Kind>();
for (const [kind, names] of Object.entries(kinds.names)) {
  for (const name of names) byName.set(name, kind as Kind);
}
const byToolKind = new Map<string, Kind>([
  ...order.filter(kind => kind !== "platform_request").map(kind => [kind, kind] as const),
  ...Object.entries(kinds.tool_kind).map(([wire, kind]) => [wire, kind as Kind] as const),
]);
const classify = (name: string, kind: string | null): Kind =>
  (kind ? byToolKind.get(kind) : undefined) ?? byName.get(name)
  ?? (kinds.prefixes.platform.some(prefix => name.startsWith(prefix)) ? "platform"
    : kinds.prefixes.mcp.some(prefix => name.startsWith(prefix)) ? "mcp" : "other");

const record = (value: unknown): Record<string, unknown> | undefined =>
  value && typeof value === "object" && !Array.isArray(value) ? value as Record<string, unknown> : undefined;
const string = (value: unknown): string => typeof value === "string" ? value : "";
const hasText = (text: string) => /[^ \t\r\n]/.test(text);
const stamp = ({ sequence, created_at }: ExecutionEvent): Stamp => ({ sequence, at: created_at ?? null });
const nonempty = (value: unknown) => value != null && value !== ""
  && (typeof value !== "object" || Object.keys(value).length > 0);
const terminal = (state: State) => state === "failed" || state === "finished";
const nodeId = (turn: string, parent: string | null) => parent === null ? "turn:" + turn : "sub:" + turn + ":" + parent;
const bySequence = (a: { sequence: number | null }, b: { sequence: number | null }) =>
  (a.sequence ?? Infinity) - (b.sequence ?? Infinity) || 0;
const byStepSequence = (a: IndexedStep, b: IndexedStep) => bySequence(a.step, b.step);
const pendingState = (running: boolean, partial: boolean): State => running ? "running" : partial ? "loading" : "unknown";
const getOrCreate = <K, V>(map: Map<K, V>, key: K, create: () => V): V => {
  let value = map.get(key);
  if (value === undefined) map.set(key, value = create());
  return value;
};

function stateOf(value: string | null): State {
  switch (value) {
    case null: case "": case "running": case "started": return "running";
    case "finished": case "completed": return "finished";
    case "failed": case "error": return "failed";
    default: return "unknown";
  }
}

function newLog(): Log {
  return { first: null, finished: null, waitingBackgroundCount: 0, tools: new Map(), requests: new Map(), texts: new Map(), steers: new Map() };
}

function addTool(log: Log, item: ExecutionEvent, id: string) {
  const { event, sequence } = item;
  const step = getOrCreate(log.tools, id, (): RawTool => ({
    id, first: stamp(item), last: sequence, parent: null, name: "", input: null, tool_kind: null, workdir: null,
    state: null, terminal: null, duration: null, exitCode: null, outputTruncated: false, outputSequence: null,
    background: false, backgroundStatus: null,
  }));
  step.last = sequence;
  step.parent ??= event.parent_item_id || null;
  if (event.name && (event.name !== "tool" || !step.name)) step.name = event.name;
  if (nonempty(event.input)) step.input = event.input;
  if (event.tool_kind) step.tool_kind = event.tool_kind;
  if (event.workdir) step.workdir = event.workdir;
  if (event.duration_ms != null) step.duration = event.duration_ms;
  if (event.output && nonempty(event.output)) {
    step.outputSequence = sequence;
    step.outputTruncated = event.output.truncated === true;
    if (event.output.exit_code != null) step.exitCode = event.output.exit_code;
  }
  if (!step.terminal) {
    const exit = event.output?.exit_code;
    if (exit != null && exit !== 0) step.state = "failed";
    else if (event.state) step.state = event.state;
    if (terminal(stateOf(step.state))) step.terminal = stamp(item);
  }
  step.background ||= record(event.input)?.run_in_background === true || event.background != null;
  if (typeof event.background === "object" && event.background?.state) {
    step.backgroundStatus = { state: event.background.state, stamp: stamp(item) };
  }
}

function addRequest(log: Log, item: ExecutionEvent, id: string) {
  const { event, sequence } = item;
  const request = getOrCreate(log.requests, id, (): RawRequest => ({ id, first: null, last: sequence, parent: null }));
  request.first ??= stamp(item);
  request.last = sequence;
  request.parent ??= event.parent_item_id || null;
  if (event.type === "approval") request.approval = event;
  else if (event.type === "approval_expired") request.expired = stamp(item);
  else if (event.type === "platform_call") request.call = event;
  else if (event.type === "platform_result") request.result = { stamp: stamp(item), body: event };
  else if (typeof event.allowed === "boolean") request.decision = { stamp: stamp(item), allowed: event.allowed };
}

function editPart(part: TextPart, { sequence, text, replace }: TextDelta) {
  if (replace) {
    part.text = text;
    if (!hasText(text)) part.sequence = null;
    else part.sequence ??= sequence;
  } else if (text) {
    part.text += text;
    if (part.sequence === null && hasText(text)) part.sequence = sequence;
  }
}

function addText(log: Log, { event, sequence }: ExecutionEvent, id: string) {
  const node = getOrCreate(log.texts, event.parent_item_id || null, () => new Map<string, Transcript>());
  const text = getOrCreate(node, id, (): Transcript => ({
    earliest: sequence, latest: sequence, part: { sequence: null, text: "" },
    ...(id === "assistant" ? { assistant: { deltas: [], parts: [], processed: 0, barriers: [], split: false } } : {}),
  }));
  text.latest = sequence;
  const delta = { sequence, text: event.text ?? "", replace: event.replace === true };
  if (text.assistant) text.assistant.deltas.push(delta);
  else editPart(text.part, delta);
}

function addEvents(log: Log, items: readonly ExecutionEvent[]) {
  for (const item of items) {
    const { event, sequence } = item;
    log.first ??= stamp(item);
    switch (event.type) {
      case "tool":
        if (event.item_id) addTool(log, item, event.item_id);
        break;
      case "approval": case "approval_expired": case "platform_call": case "platform_result": case "decision_sent":
        if (event.request_id) addRequest(log, item, event.request_id);
        break;
      case "text":
        if (event.item_id) addText(log, item, event.item_id);
        break;
      case "steer": {
        const id = "s:" + (event.steer_id || "#" + sequence);
        const steer = getOrCreate(log.steers, id, () => ({
          parent: null as string | null, last: sequence,
          row: { type: "steer" as const, id, sequence, text: "", state: null as string | null },
        }));
        steer.last = sequence;
        steer.parent ??= event.parent_item_id || null;
        if (event.text != null) steer.row.text = event.text;
        if (event.state != null) steer.row.state = event.state;
        break;
      }
      case "finished":
        log.finished ??= stamp(item);
        break;
      case "background_waiting":
        log.waitingBackgroundCount = event.waiting === true ? event.count ?? 0 : 0;
        break;
    }
  }
}

/** Only ACP's fallback id can be split by the first appearance of another row. */
function splitAssistant(text: AssistantText, barriers: number[]): TextPart[] {
  const previous = text.deltas[text.processed - 1]?.sequence ?? -Infinity;
  let barrier = 0;
  while (barriers[barrier] !== undefined && barriers[barrier]! < previous && barriers[barrier] === text.barriers[barrier]) barrier++;
  if ((barriers[barrier] ?? Infinity) < previous || (text.barriers[barrier] ?? Infinity) < previous) {
    text.processed = 0;
    text.parts = [];
    text.split = false;
    barrier = 0;
  }
  let last = text.parts.at(-1);
  for (; text.processed < text.deltas.length; text.processed++) {
    const delta = text.deltas[text.processed]!;
    while ((barriers[barrier] ?? Infinity) < delta.sequence) {
      if (last?.sequence != null) text.split = true;
      barrier++;
    }
    if (delta.replace && text.parts.length > 1) {
      if (text.parts.map(part => part.text).join("") === delta.text) continue;
      text.parts.length = 1;
      last = text.parts[0];
      text.split = false;
    }
    if (!last || (!delta.replace && delta.text && text.split)) {
      last = { sequence: null, text: "" };
      text.parts.push(last);
      text.split = false;
    }
    editPart(last, delta);
    if (last.sequence === null) text.split = false;
  }
  text.barriers = barriers;
  // A barrier before the last processed delta has already been accounted for.
  // A later one will be considered when the next delta arrives.
  return text.parts;
}

function blankStep(sequence: number | null, started_at: number | null, kind: Kind, name: string): ExecutionStep {
  return {
    sequence, started_at, kind, name, agent_name: null, title: "", state: "unknown", raw_state: null,
    finished_at: null, duration_ms: null, duration_source: null, exit_code: null, output_sequence: null,
    output_truncated: false, node_id: null, children: 0, current: null, failed_inside: 0, placeholder: false,
    background: false, decision: null, workdir: null,
  };
}

function commandTitle(command: unknown): string {
  return Array.isArray(command) && command.every(part => typeof part === "string") ? command.join(" ") : string(command);
}

function toolTitle(kind: Kind, input: unknown): string {
  if (kind === "thinking") return "";
  if (typeof input === "string") return input;
  const values = record(input);
  if (!values) return "";
  if (kind === "subagent") return string(values.description) || string(values.prompt);
  return commandTitle(values.command) || string(values.file_path) || string(values.path)
    || string(Object.entries(values).find(([key, value]) => !/^\d+$/.test(key) && typeof value === "string" && value)?.[1]);
}

function projectTool(raw: RawTool): IndexedStep {
  const { first, last, terminal, parent, id } = raw;
  const kind = classify(raw.name, raw.tool_kind);
  const step = blankStep(first.sequence, first.at, kind, raw.name);
  let state = stateOf(raw.state);
  let end = terminal;
  if (state === "unknown") step.raw_state = raw.state;
  step.title = toolTitle(kind, raw.input);
  if (kind === "subagent") {
    const input = record(raw.input);
    step.agent_name = string(input?.subagent_type) || string(input?.description) || raw.name || null;
  }
  step.background = raw.background || raw.name === "spawnAgent" || kind === "background_command";
  if (kind === "command" && step.background) step.kind = "background_command";
  step.exit_code = raw.exitCode;
  step.output_sequence = raw.outputSequence;
  step.output_truncated = raw.outputTruncated;
  step.workdir = raw.workdir;
  if (raw.backgroundStatus) {
    switch (raw.backgroundStatus.state) {
      case "running": case "finished": case "failed": case "stopped": state = raw.backgroundStatus.state; break;
      default: state = "unknown";
    }
    step.raw_state = state === "unknown" ? raw.backgroundStatus.state : null;
    end = state === "finished" || state === "failed" || state === "stopped" ? raw.backgroundStatus.stamp : null;
  }
  step.state = state;
  step.finished_at = end?.at ?? null;
  if (raw.duration !== null) {
    step.duration_ms = raw.duration;
    step.duration_source = "reported";
  } else if (terminal && terminal.sequence !== first.sequence && terminal.at !== null && first.at !== null) {
    step.duration_ms = terminal.at - first.at;
    step.duration_source = "measured";
  }
  return { id: "t:" + id, parent, last, terminal: end?.sequence ?? null, step };
}

function decisionsOf(input: ExecutionInput) {
  return new Map(Object.entries(input.turn.decisions ?? {}).map(([id, value]): [string, Decision] =>
    [id, typeof value === "object" && value !== null ? value : { decision: value }]));
}

function requestStep(raw: RawRequest, saved: Decision | undefined, turn: string, partial: boolean): IndexedStep | undefined {
  const { approval, result, call, first, id, last, expired } = raw;
  if (!approval && !result && !call && !expired && !saved) return;
  const input = saved?.input ?? approval?.input ?? call?.arguments ?? call?.input;
  const meta = result?.body.call;
  const name = saved?.tool || approval?.tool || call?.name || meta?.tool || "";
  const kind = name === "ferry_ask_user" || name === "mcp__ferry__ferry_ask_user" ? "question"
    : result || call || name.startsWith("ferry_") ? "platform" : "approval";
  const step = blankStep(first?.sequence ?? null, first?.at ?? null, kind, name);
  const values = record(input);
  if (kind === "platform") {
    step.title = [string(meta?.method) || string(values?.method), string(meta?.path) || string(values?.path)].filter(Boolean).join(" ");
  } else if (kind === "approval") step.title = commandTitle(values?.command ?? input);
  step.decision = saved && Object.hasOwn(saved, "decision") ? saved.decision ?? null : raw.decision?.allowed ?? null;

  let ended: Stamp | undefined;
  const unresolved = (approval || saved || expired) && step.decision === null;
  if (unresolved) {
    step.state = saved?.resolved || expired ? "finished" : turn === "running" ? "waiting" : "undecided";
    ended = expired;
  } else if (result) {
    const data = record(result.body.result);
    step.state = data?.ok === false || (typeof data?.status === "number" && data.status >= 400) ? "failed" : "finished";
    ended = result.stamp;
  } else if (kind === "approval" && step.decision !== null) {
    step.state = "finished";
    ended = expired ?? raw.decision?.stamp;
  } else {
    step.state = pendingState(activeStates.has(turn), partial);
  }
  step.output_sequence = result?.stamp.sequence ?? null;
  step.finished_at = ended?.at ?? null;
  return { id: "r:" + id, parent: raw.parent || saved?.parent_item_id || null, last, terminal: ended?.sequence ?? null, step };
}

/** Break one edge per cycle, at the earliest member. Iterative for deeply nested agents. */
function breakCycles(tools: Map<string, IndexedStep>) {
  const visited = new Set<string>();
  for (const start of tools.keys()) {
    if (visited.has(start)) continue;
    const path = new Map<string, IndexedStep>();
    let id: string | null = start;
    while (id !== null && !visited.has(id)) {
      const member: IndexedStep = tools.get(id)!;
      path.set(id, member);
      visited.add(id);
      id = member.parent;
    }
    const member = id === null ? undefined : path.get(id);
    if (!member) continue;
    let earliest = member;
    for (let next = path.get(member.parent!); next !== member; next = path.get(next!.parent!)) {
      if (byStepSequence(next!, earliest) < 0) earliest = next!;
    }
    earliest.parent = null;
  }
}

const recentFailure = (a: IndexedFailure, b: IndexedFailure) => a.sequence - b.sequence;
function addFailure(failures: IndexedFailure[], failure: IndexedFailure) {
  failures.push(failure);
  failures.sort(recentFailure);
  if (failures.length > 3) failures.shift();
}

function summarize(items: readonly IndexedStep[]): Summary {
  const counts = new Map<CountKind, number>();
  let failed = 0, failed_inside = 0, unknown = 0;
  for (const { id, step } of items) {
    const { kind, state } = step;
    if (kind !== "approval" && kind !== "question") {
      const key = kind === "platform" && id.startsWith("r:") ? "platform_request" : kind;
      counts.set(key, (counts.get(key) ?? 0) + 1);
    }
    if (state === "failed") failed++;
    if (state === "unknown") unknown++;
    failed_inside += step.failed_inside;
  }
  const sorted = new Map<CountKind, number>();
  for (const kind of order) {
    const count = counts.get(kind);
    if (count !== undefined) sorted.set(kind, count);
  }
  return { counts: sorted, failed, failed_inside, unknown };
}

function node(steps: IndexedStep[], breaks: (TextRow | SteerRow)[], running: boolean, failures: IndexedFailure[]): IndexedNode {
  const summary = summarize(steps);
  let latestTerminal: IndexedStep | undefined;
  const waiting: string[] = [];
  for (const item of steps) {
    const { state, kind } = item.step;
    if (state === "waiting") waiting.push(item.id);
    if (running && item.terminal !== null && terminal(state)
      && kind !== "thinking" && kind !== "approval" && kind !== "question"
      && item.terminal > (latestTerminal?.terminal ?? -Infinity)) latestTerminal = item;
  }
  return { steps, breaks, summary, waiting, latestTerminal, failures, failureCount: summary.failed + summary.failed_inside };
}

function project(input: ExecutionInput, log: Log, decisions: ReadonlyMap<string, Decision>, names: ReadonlyMap<string, string>): ExecutionIndex {
  const { id: turn, state } = input.turn;
  const root = nodeId(turn, null);
  const running = activeStates.has(state);
  const partial = input.has_more === true;
  const tools = new Map<string, IndexedStep>();
  for (const raw of log.tools.values()) tools.set(raw.id, projectTool(raw));
  const requests: IndexedStep[] = [];
  const decisionsWithoutEvents = new Map(decisions);
  for (const [id, raw] of log.requests) {
    // A receipt does not become a timeline step on its own.
    if (!raw.approval && !raw.result && !raw.call && !raw.expired) continue;
    const item = requestStep(raw, decisions.get(id), state, partial);
    if (item) requests.push(item);
    decisionsWithoutEvents.delete(id);
  }
  for (const id of [...decisionsWithoutEvents.keys()].sort()) {
    const saved = decisionsWithoutEvents.get(id)!;
    if (saved.decision != null || saved.resolved) continue;
    const item = requestStep({ id, first: null, last: -Infinity, parent: null }, saved, state, partial);
    if (item) requests.push(item);
  }

  const childSteps = new Map<string | null, IndexedStep[]>();
  const ownLatest = new Map<string | null, number>();
  const firstNonStep = new Map<string, number>();
  const ensureParent = (id: string | null, sequence: number) => {
    if (id === null) return;
    const member = tools.get(id);
    if (member) {
      if (member.step.placeholder && Number.isFinite(sequence) && sequence < (member.step.sequence ?? Infinity)) {
        member.step.sequence = sequence;
      }
      return;
    }
    const step = blankStep(Number.isFinite(sequence) ? sequence : null, null, "subagent", "");
    step.placeholder = step.background = true;
    step.state = "not_reported";
    tools.set(id, { id: "t:" + id, parent: null, last: Number.isFinite(sequence) ? sequence : -Infinity, terminal: null, step });
  };

  for (const item of tools.values()) ensureParent(item.parent, item.step.sequence ?? Infinity);
  for (const item of requests) ensureParent(item.parent, item.step.sequence ?? Infinity);
  for (const [parent, texts] of log.texts) {
    for (const text of texts.values()) {
      if (parent !== null) firstNonStep.set(parent, Math.min(firstNonStep.get(parent) ?? Infinity, text.earliest));
      ownLatest.set(parent, Math.max(ownLatest.get(parent) ?? -Infinity, text.latest));
    }
  }
  for (const { parent, last, row } of log.steers.values()) {
    if (parent !== null) firstNonStep.set(parent, Math.min(firstNonStep.get(parent) ?? Infinity, row.sequence));
    ownLatest.set(parent, Math.max(ownLatest.get(parent) ?? -Infinity, last));
  }
  for (const [parent, sequence] of firstNonStep) {
    if (tools.get(parent)?.step.sequence == null) ensureParent(parent, sequence);
  }
  breakCycles(tools);

  const childrenFor = (parent: string | null) => getOrCreate(childSteps, parent, () => []);
  const chronological = [...tools.values(), ...requests].sort(byStepSequence);
  for (const item of chronological) childrenFor(item.parent).push(item);

  const steers = new Map<string | null, SteerRow[]>();
  for (const { parent, row } of log.steers.values()) getOrCreate(steers, parent, () => []).push({ ...row });
  const nodes = new Map<string, IndexedNode>();
  const queue: (string | null)[] = [null];
  for (let i = 0; i < queue.length; i++) {
    for (const child of childSteps.get(queue[i]!) ?? []) {
      if (!child.id.startsWith("t:")) continue;
      const id = child.id.slice(2);
      if (child.step.kind === "subagent" || childSteps.has(id) || ownLatest.has(id)) {
        child.step.node_id = nodeId(turn, id);
        queue.push(id);
      }
    }
  }

  const subtreeLatest = new Map<string, number>();
  const subtreeBusy = new Map<string, boolean>();
  for (let i = queue.length - 1; i >= 0; i--) {
    const parent = queue[i] ?? null;
    const steps = childSteps.get(parent) ?? [];
    const owner = nodeId(turn, parent);
    const failures: IndexedFailure[] = [];
    let latest = ownLatest.get(parent) ?? -Infinity;
    let busy = false;
    for (const item of steps) {
      const { step } = item;
      const nested = step.node_id ? nodes.get(step.node_id) : undefined;
      if (nested) {
        step.children = nested.steps.length;
        for (let at = nested.steps.length - 1; at >= 0; at--) {
          if (nested.steps[at]!.step.state === "running") {
            step.current = nested.steps[at]!.id;
            break;
          }
        }
        step.failed_inside = nested.failureCount;
        if (step.kind === "subagent" && item.terminal !== null && (subtreeLatest.get(step.node_id!) ?? -Infinity) > item.terminal) {
          step.background = true;
        }
        if (!running) for (const failure of nested.failures) addFailure(failures, failure);
      }
      const raw = item.id.startsWith("t:") ? log.tools.get(item.id.slice(2)) : undefined;
      const nestedBusy = step.node_id ? subtreeBusy.get(step.node_id) === true : false;
      if (step.background) {
        step.duration_ms = null;
        step.duration_source = null;
        if (!raw?.backgroundStatus && (step.state === "finished" || step.placeholder)) {
          step.state = running && nestedBusy ? "running" : "not_reported";
        }
      }
      if (step.state === "running" && !raw?.backgroundStatus) step.state = pendingState(running, partial);
      if (!running && step.state === "failed") {
        addFailure(failures, { node_id: owner, step_id: item.id, sequence: item.terminal ?? step.sequence ?? -Infinity });
      }
      latest = Math.max(latest, item.last, step.node_id ? subtreeLatest.get(step.node_id) ?? -Infinity : -Infinity);
      busy ||= nestedBusy || step.state === "running" || step.state === "waiting";
    }
    subtreeLatest.set(owner, latest);
    subtreeBusy.set(owner, busy);

    const breaks: (TextRow | SteerRow)[] = [...(steers.get(parent) ?? [])];
    for (const [item, text] of log.texts.get(parent) ?? []) {
      const parts = text.assistant
        ? splitAssistant(text.assistant, [...steps.flatMap(step => step.step.sequence ?? []), ...breaks.filter(row => row.type === "steer").map(row => row.sequence)].sort((a, b) => a - b))
        : [text.part];
      parts.forEach((part, number) => {
        if (part.sequence !== null) breaks.push({ type: "text", id: "m:" + item + ":" + number, sequence: part.sequence, text: part.text });
      });
    }
    breaks.sort(bySequence);
    nodes.set(owner, node(steps, breaks, running, failures));
  }

  const active: string[] = [];
  const subagents: Subagent[] = [];
  for (const { id, parent, step } of chronological) {
    if (step.node_id) subagents.push({ node_id: step.node_id, parent: nodeId(turn, parent), step: id });
    if (running && (step.kind === "subagent" || step.kind === "background_command")
      && (step.state === "running" || step.state === "not_reported")) active.push(id);
  }
  const start = log.first?.at;
  const finished = log.finished?.at;
  const elapsed = partial || start == null || finished == null ? null : finished - start;
  const runningBackground = running ? log.waitingBackgroundCount : 0;
  return { root, partial, nodes, names, active, subagents, elapsed, running,
    runningBackground, backgroundWaiting: runningBackground > 0 };
}

function selectedEvents(input: ExecutionInput) {
  const unique = new Map<number, ExecutionEvent>();
  for (const item of input.events ?? []) {
    if (item.turn_id === input.turn.id && !unique.has(item.sequence)) unique.set(item.sequence, item);
  }
  return unique;
}

function defaultNames(input: ExecutionInput) {
  const names = new Map<string, string>();
  for (const entry of input.nodes ?? []) if (entry.agent_name) names.set(entry.id, entry.agent_name);
  return names;
}

/** Merge one turn. Sequence numbers are immutable within that turn. */
export function buildIndex(input: ExecutionInput): ExecutionIndex {
  const log = newLog();
  addEvents(log, [...selectedEvents(input).values()].sort(bySequence));
  return project(input, log, decisionsOf(input), defaultNames(input));
}

const groups: readonly Group[] = ["background", "subagents", "activity"];
const groupOf = (kind: Kind): Group => kind === "subagent" ? "subagents" : kind === "background_command" ? "background" : "activity";
const groupPriority: readonly State[] = ["waiting", "running", "failed", "unknown", "not_reported", "loading"];
const individual = ({ id, step }: IndexedStep): StepRow => ({ type: "step", id, sequence: step.sequence });

function groupedRow(id: string, group: Group, items: IndexedStep[], latest: IndexedStep | undefined): GroupRow {
  const states = new Set<State>();
  const waiting: IndexedStep[] = [], running: IndexedStep[] = [], abnormal: IndexedStep[] = [];
  let last: IndexedStep | undefined;
  for (const item of items) {
    const { state } = item.step;
    states.add(state);
    if (state === "waiting") waiting.push(item);
    if (state === "running") running.push(item);
    if (item === latest) last = item;
    else if (state === "failed" || state === "unknown") abnormal.push(item);
  }
  const pinned = [...new Set([...waiting, ...running.slice(-3), ...abnormal.slice(-3), ...(last ? [last] : [])])];
  pinned.sort(byStepSequence);
  return {
    type: "group", id, group, sequence: items[0]!.step.sequence!,
    state: groupPriority.find(state => states.has(state)) ?? "finished",
    steps: items.map(item => item.id), pinned: pinned.map(item => item.id),
    more_running: Math.max(0, running.length - 3), more_failed: Math.max(0, abnormal.length - 3),
    ...summarize(items),
  };
}

function rowsFor(id: string, data: IndexedNode): ExecutionView["rows"] {
  const rows: (TextRow | SteerRow | StepRow | GroupRow)[] = [];
  let segment: IndexedStep[] = [];
  const flush = () => {
    if (!segment.length) return;
    const byGroup = new Map<Group, IndexedStep[]>();
    for (const item of segment) getOrCreate(byGroup, groupOf(item.step.kind), () => []).push(item);
    const lines: (StepRow | GroupRow)[] = [];
    for (const group of groups) {
      const items = byGroup.get(group);
      if (!items) continue;
      let count = 0;
      for (const { step } of items) if (step.kind !== "approval" && step.kind !== "question") count++;
      if (count < 2) for (const item of items) lines.push(individual(item));
      else lines.push(groupedRow("g:" + id + "|" + segment[0]!.id + "|" + group, group, items, data.latestTerminal));
    }
    lines.sort(bySequence);
    for (const line of lines) rows.push(line);
    segment = [];
  };
  let next = 0;
  for (const separator of data.breaks) {
    while (next < data.steps.length && (data.steps[next]!.step.sequence ?? Infinity) <= separator.sequence) {
      segment.push(data.steps[next++]!);
    }
    flush();
    rows.push(separator);
  }
  while (next < data.steps.length && data.steps[next]!.step.sequence !== null) segment.push(data.steps[next++]!);
  flush();
  while (next < data.steps.length) rows.push(individual(data.steps[next++]!));
  return rows;
}

/** Read only the requested node. Names are keyed by the full node id. */
export function nodeView(index: ExecutionIndex, node_id: string, names = index.names): ExecutionView {
  const data = index.nodes.get(node_id);
  const root = node_id === index.root;
  const steps = new Map<string, ExecutionStep>();
  for (const { id, step } of data?.steps ?? []) {
    const name = step.node_id && names.get(step.node_id);
    steps.set(id, name && name !== step.agent_name ? { ...step, agent_name: name } : step);
  }
  return {
    version: 1, node_id, found: !!data, partial: !!data && index.partial,
    rows: data ? rowsFor(node_id, data) : [], steps, waiting: data?.waiting ?? [],
    ...(data?.summary ?? summarize([])),
    failed_rows: data?.failures.map(({ node_id, step_id }) => ({ node_id, step_id })) ?? [],
    failed_more: !index.running && data ? Math.max(0, data.failureCount - 3) : 0,
    elapsed_ms: root ? index.elapsed : null, active: root ? index.active : [], subagents: root ? index.subagents : [],
  };
}

function sameNames(a: ReadonlyMap<string, string>, b: ReadonlyMap<string, string>) {
  return a.size === b.size && [...a].every(([id, name]) => b.get(id) === name);
}

/** Stable decision snapshot. Object key order does not affect decisions. */
function decisionKey(value: unknown): string {
  if (Array.isArray(value)) return "[" + value.map(decisionKey).join(",") + "]";
  const obj = record(value);
  if (!obj) return JSON.stringify(value) ?? "null";
  return "{" + Object.keys(obj).sort().map(key => JSON.stringify(key) + ":" + decisionKey(obj[key])).join(",") + "}";
}

type CachedTurn = {
  log: Log;
  current: ExecutionIndex;
  sequences: Set<number>;
  last: number;
  metadata: string;
};
type CachedView = { names: ReadonlyMap<string, string>; view: ExecutionView };

/** One cache per conversation. Pass complete snapshots; only a strict suffix is folded in place. */
export function createExecutionViewCache() {
  const turns = new Map<string, CachedTurn>();
  let views = new WeakMap<ExecutionIndex, Map<string, CachedView>>();
  return {
    index(input: ExecutionInput): ExecutionIndex {
      const id = input.turn.id;
      const previous = turns.get(id);
      const unique = selectedEvents(input);
      const changed: ExecutionEvent[] = [];
      let known = 0;
      for (const [sequence, item] of unique) {
        if (previous?.sequences.has(sequence)) known++;
        else changed.push(item);
      }
      const append = previous && known === previous.sequences.size
        && changed.every(event => event.sequence > previous.last);
      const names = defaultNames(input);
      const metadata = decisionKey([input.turn.state, input.has_more === true, input.turn.decisions ?? {}]);
      if (append && !changed.length && previous.metadata === metadata) {
        if (sameNames(previous.current.names, names)) return previous.current;
        previous.current = { ...previous.current, names };
        return previous.current;
      }
      const pending = append ? changed : [...unique.values()];
      pending.sort(bySequence);
      const log = append ? previous.log : newLog();
      const sequences = append ? previous.sequences : new Set<number>();
      for (const event of pending) sequences.add(event.sequence);
      const last = pending.at(-1)?.sequence ?? (append ? previous.last : -Infinity);
      addEvents(log, pending);
      const current = project(input, log, decisionsOf(input), names);
      turns.set(id, { log, current, sequences, last, metadata });
      return current;
    },
    view(index: ExecutionIndex, node_id: string, names = index.names): ExecutionView {
      let byId = views.get(index);
      if (!byId) views.set(index, byId = new Map());
      const prior = byId.get(node_id);
      if (prior && sameNames(prior.names, names)) return prior.view;
      const view = nodeView(index, node_id, names);
      byId.set(node_id, { names: new Map(names), view });
      return view;
    },
    clear() {
      turns.clear();
      views = new WeakMap();
    },
  };
}
