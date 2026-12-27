import { useEffect, useEffectEvent, useRef, useState } from "react";
import { api, ApiError } from "../../shared/api/api";
import { queryString } from "../../shared/api/resource";
import { currentLocale } from "../../shared/i18n/locale";
import { formatDate, useWorkspaceTimezone } from "../../shared/timezone";
import { IdentityAvatar } from "../../shared/ui/identity-avatar";
import { conversationText as t } from "./resource-config";
import { CollapsibleMessage } from "./CollapsibleMessage";
import { ConversationMessage } from "./ConversationMarkdown";

interface Block { line_offset: number; block_no: number; role: string; body: string; created_at?: number }

export function TerminalHistory({ endpoint, active, revision, waiting, agentId, agentName, onRevoked }: {
  endpoint: string; active: boolean; revision: number; waiting: boolean;
  agentId: string | undefined; agentName: string | undefined;
  onRevoked: () => void;
}) {
  const [blocks, setBlocks] = useState<Block[]>([]);
  const [loaded, setLoaded] = useState(false);
  const [offline, setOffline] = useState(false);
  const tail = useRef<Block>(null);
  const revoke = useEffectEvent(onRevoked);
  const timezone = useWorkspaceTimezone();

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
        <ol className="min-w-0">
          {blocks.map(block => {
            const own = block.role === "user";
            const date = block.created_at ? new Date(block.created_at) : undefined;
            return <li key={`${block.line_offset}/${block.block_no}`}
              className={`relative my-2 flex min-w-0 gap-2.5 rounded-lg px-1 py-1.5 sm:px-3 ${own ? "justify-end" : ""}`}>
              {!own && <IdentityAvatar kind="agent" id={agentId || ""} name={agentName || t("agent")} className="mt-0.5 size-10" />}
              <div data-message-bubble className={`min-w-0 rounded-xl border px-3 py-2.5 shadow-xs sm:px-4 ${own
                ? "flex w-fit max-w-[85%] flex-col rounded-tr-sm border-primary/30 bg-primary/10 text-foreground"
                : "flex-1 rounded-tl-sm bg-card text-card-foreground"}`}>
                {(!own || date) && <div className={`flex flex-wrap items-center gap-x-2 text-xs text-muted-foreground ${own ? "order-last mt-1 justify-end" : "mb-1 min-h-6"}`}>
                  {!own && <span className="font-semibold text-foreground">{agentName || t("agent")}</span>}
                  {date && <time dateTime={date.toISOString()} title={formatDate(date, timezone, "datetime", currentLocale())}>
                    {formatDate(date, timezone, "time", currentLocale(), { hour: "2-digit", minute: "2-digit" })}
                  </time>}
                </div>}
                {own ? <CollapsibleMessage><p className="whitespace-pre-wrap break-words text-sm leading-relaxed">{block.body}</p></CollapsibleMessage>
                  : <ConversationMessage endpoint={endpoint} streaming={false}>{block.body}</ConversationMessage>}
              </div>
            </li>;
          })}
        </ol>
      </div>
    </div>
  </section>;
}
