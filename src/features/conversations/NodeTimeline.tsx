import { useMemo } from "react";
import { ExecutionRows, type ExecutionRowsProps } from "./ExecutionRows";
import { buildIndex, nodeView, type ExecutionInput } from "./execution-view";
import { useExecutionOpen } from "./execution-open";

/** Both the conversation and the panel display the same indexed rows. */
export function NodeTimeline({ nodeId, events, turn, index, openState, ...props }: {
  nodeId: string;
  turn?: ExecutionInput["turn"] | undefined;
  index?: ExecutionRowsProps["index"] | undefined;
  openState?: ExecutionRowsProps["openState"] | undefined;
} & Omit<ExecutionRowsProps, "index" | "view" | "openState">) {
  const local = useExecutionOpen(undefined);
  const fallback = useMemo(() => index ?? buildIndex({
    turn: turn ?? { id: nodeId.split(":")[1] ?? "", state: "running" },
    events,
  }), [events, index, nodeId, turn]);
  const view = useMemo(() => nodeView(fallback, nodeId), [fallback, nodeId]);
  return <ExecutionRows {...props} index={fallback} view={view} events={events} openState={openState ?? local} />;
}
