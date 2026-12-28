export type ChatBlock = "unsupported" | "unknown" | "waiting" | "busy" | "draft" | "occupied" |
  "alternate" | "pending" | "stopped" | "slash" | "invalid_text" | "echo" | "limit";

export type ChatReceipt = { send_id: string; result:
  | { status: "sending" | "unconfirmed" | "never_admitted" | "dismissed" }
  | { status: "sent"; line_offset: number | null }
  | { status: "not_sent"; reason: ChatBlock } };

export type ChatUpdate = {
  connection_id: string;
  chat: { reason: ChatBlock | null; receipt: ChatReceipt | null };
};

export const chatReason = {
  unsupported: "terminalReplyInTerminal",
  unknown: "terminalChatUnknown",
  waiting: "terminalChatApproval",
  busy: "terminalChatQueued",
  draft: "terminalChatDraft",
  occupied: "terminalAnotherWindow",
  alternate: "terminalChatAlternate",
  pending: "terminalChatUnconfirmed",
  stopped: "terminalEnded",
  slash: "terminalChatSlash",
  invalid_text: "terminalChatInvalid",
  echo: "terminalChatEcho",
  limit: "terminalChatLimit",
} as const satisfies Record<ChatBlock, string>;

export function terminalRequestId(now = Date.now()) {
  const bytes = crypto.getRandomValues(new Uint8Array(16));
  const prefix = now.toString(16).padStart(12, "0");
  bytes[6] = (bytes[6]! & 15) | 112;
  bytes[8] = (bytes[8]! & 63) | 128;
  const suffix = Array.from(bytes.slice(6), byte => byte.toString(16).padStart(2, "0")).join("");
  return `${prefix.slice(0, 8)}-${prefix.slice(8)}-${suffix.slice(0, 4)}-${suffix.slice(4, 8)}-${suffix.slice(8)}`;
}
