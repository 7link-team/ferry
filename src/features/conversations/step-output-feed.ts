import { createContext, useCallback, useMemo, useState } from "react";

export interface StepOutput {
  turn_id: string;
  item_id: string;
  text: string;
  truncated: boolean;
  updated_at: number;
}

export const outputKey = (turn: string, item: string) => JSON.stringify([turn, item]);

export const StepOutputFeed = createContext<{
  active: ReadonlySet<string>;
  items: ReadonlyMap<string, StepOutput>;
  open: (turn: string, item: string) => () => void;
} | null>(null);

export const validOutputItem = (item: string) => !!item && !item.endsWith(" ") && Array.from(item).length <= 256
  && !/[\u0000-\u001f\u007f-\u009f]/.test(item);

export function useStepOutputSelection() {
  const [openSteps, setOpenSteps] = useState<ReadonlyMap<string, {
    turn: string; item: string; count: number;
  }>>(() => new Map());
  const open = useCallback((turn: string, item: string) => {
    if (!validOutputItem(item) || !/^[1-9]\d*$/.test(turn)) return () => {};
    const key = outputKey(turn, item);
    const change = (delta: number) => setOpenSteps(steps => {
      const next = new Map(steps);
      const count = (next.get(key)?.count ?? 0) + delta;
      if (count > 0) next.set(key, { turn, item, count });
      else next.delete(key);
      return next;
    });
    change(1);
    return () => change(-1);
  }, []);
  const query = useMemo(() => {
    const turns = new Map<string, string[]>();
    for (const { turn, item } of [...openSteps.values()].reverse()) {
      let commands = turns.get(turn);
      if (!commands) {
        if (turns.size === 2) continue;
        commands = [];
        turns.set(turn, commands);
      }
      if (commands.length < 8) commands.push(item);
    }
    return turns.size ? JSON.stringify([...turns]) : "";
  }, [openSteps]);
  return { open, query };
}
