import { useEffect, useEffectEvent, useRef, useState } from "react";
import { api, ApiError } from "../../shared/api/api";
import { queryString } from "../../shared/api/resource";
import { conversationText as t } from "./resource-config";

interface Block { line_offset: number; block_no: number; role: string; body: string }

export function TerminalHistory({ endpoint, active, revision, waiting, onRevoked }: {
  endpoint: string; active: boolean; revision: number; waiting: boolean;
  onRevoked: () => void;
}) {
  const [blocks, setBlocks] = useState<Block[]>([]);
  const [loaded, setLoaded] = useState(false);
  const [offline, setOffline] = useState(false);
  const tail = useRef<Block>(null);
  const revoke = useEffectEvent(onRevoked);

  useEffect(() => {
    const controller = new AbortController();
    let timer: ReturnType<typeof setTimeout>;
    let fetching = false;
    const update = async () => {
      if (fetching) return;
      fetching = true;
      try {
        do {
          const { items } = await api<{ items: Block[] }>(`${endpoint}/messages${queryString({
            line_offset: tail.current?.line_offset, block_no: tail.current?.block_no, limit: 100,
          })}`, { signal: controller.signal });
          if (controller.signal.aborted) return;
          setOffline(false);
          setLoaded(true);
          if (items.length) {
            tail.current = items.at(-1)!;
            setBlocks(previous => {
              const last = previous.at(-1);
              return [...previous, ...items.filter(item => !last || item.line_offset > last.line_offset ||
                (item.line_offset === last.line_offset && item.block_no > last.block_no))];
            });
          }
          if (items.length < 100) break;
        } while (!controller.signal.aborted);
      } catch (cause) {
        if (controller.signal.aborted) return;
        if (cause instanceof ApiError && [401, 403, 404].includes(cause.status)) {
          setBlocks([]);
          revoke();
          return;
        }
        setOffline(true);
      } finally {
        fetching = false;
        if (!controller.signal.aborted) timer = setTimeout(update, 3000);
      }
    };
    void update();
    return () => { controller.abort(); clearTimeout(timer); };
  }, [endpoint, revision]);

  return <section hidden={!active} className="min-h-0 min-w-0 flex-1 overflow-hidden" aria-label={t("terminalChat")}>
    <div className="conversation-feed h-full min-w-0 overflow-y-auto px-3 py-3">
      <div className="mx-auto grid max-w-3xl gap-3">
        <p className="text-sm text-muted-foreground">{t("terminalReplyInTerminal")}</p>
        {offline ? <p role="status">{t("terminalOffline")}</p>
          : !loaded ? <p role="status">{t("terminalLoading")}</p>
          : blocks.length === 0 && <p role="status">{t(waiting ? "terminalWaiting" : "terminalEmpty")}</p>}
        <ol className="grid min-w-0 gap-3">
          {blocks.map(block => <li key={`${block.line_offset}/${block.block_no}`}
            className="min-w-0 rounded-lg border bg-card px-3 py-2">
            <p className="text-sm font-medium">{t(block.role === "user" ? "terminalRecordUser" : "terminalRecordAgent")}</p>
            <p className="whitespace-pre-wrap [overflow-wrap:anywhere]">{block.body}</p>
          </li>)}
        </ol>
      </div>
    </div>
  </section>;
}
