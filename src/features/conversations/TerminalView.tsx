import { useEffect, useEffectEvent, useRef, useState } from "react";
import { currentLocale } from "../../shared/i18n/locale";
import { Button } from "../../shared/ui/button";
import { useTheme } from "../../shared/theme/theme";
import { openTerminalSurface, terminalTheme } from "../hosts/HostTerminal";
import { useTerminalPalette } from "../hosts/terminal-palette";
import { conversationText as t } from "./resource-config";

export type TerminalPhase = "starting" | "running" | "stopping" | "unknown" | "ended";
type Frame = { generation: number } & (
  | { type: "snapshot"; seq: number; part: number; parts: number; bytes: number[] }
  | { type: "output"; seq: number; bytes: number[] }
  | { type: "resize"; seq: number; cols: number; rows: number }
  | { type: "gap"; seq: number }
  | { type: "writer_state"; epoch: number | null }
  | { type: "input_result"; epoch: number; seq: number; status: "applied" | "rejected" | "unknown" }
  | { type: "state"; phase: TerminalPhase }
  | { type: "history_changed" | "revoked" }
);

export function TerminalView({ endpoint, generation, phase, active, writable, onState, onHistory, onRevoked }: {
  endpoint: string; generation: number; phase: TerminalPhase; active: boolean; writable: boolean;
  onState: (phase: TerminalPhase) => void; onHistory: () => void; onRevoked: () => void;
}) {
  const mount = useRef<HTMLDivElement>(null);
  const escape = useRef<HTMLButtonElement>(null);
  const surface = useRef<ReturnType<typeof openTerminalSurface>>(null);
  const actions = useRef<{ take: () => void; release: () => void; resize: () => void }>(null);
  const [online, setOnline] = useState(false);
  const [disconnected, setDisconnected] = useState(false);
  const [ready, setReady] = useState(false);
  const [writer, setWriter] = useState<number | null>(null);
  const [notice, setNotice] = useState("");
  const [populated, setPopulated] = useState(false);
  const { palette } = useTerminalPalette();
  const theme = useTheme();
  const readTheme = useEffectEvent((element: HTMLElement) => terminalTheme(element, palette));
  const canType = useEffectEvent(() => active && writable);
  const callbacks = useEffectEvent((frame: Frame) => {
    if (frame.type === "state") onState(frame.phase);
    else if (frame.type === "history_changed") onHistory();
    else if (frame.type === "revoked") onRevoked();
  });

  useEffect(() => {
    const element = mount.current;
    if (!element) return;
    const opened = openTerminalSurface(element, readTheme(element), true);
    const { terminal, fit } = opened;
    surface.current = opened;
    terminal.resize(120, 30);
    terminal.attachCustomKeyEventHandler(event => {
      if (event.key === "Escape" && event.shiftKey) {
        if (event.type === "keydown") escape.current?.focus();
        return false;
      }
      return true;
    });
    let socket: WebSocket | undefined;
    let disposed = false;
    let revoked = false;
    let timer: ReturnType<typeof setTimeout>;
    let retry = 250;
    let rendered: number | undefined;
    let application = 0;
    let applying = false;
    let epoch: number | null = null;
    let sequence = 0;
    let observedPhase: TerminalPhase | undefined;
    let snapshot: { seq: number; parts: number; bytes: Uint8Array[]; size: number } | undefined;
    const pending = new Set<number>();
    const send = (type: string, args: Record<string, unknown> = {}) => {
      if (socket?.readyState !== WebSocket.OPEN || socket.bufferedAmount > 256 * 1024) return false;
      socket.send(JSON.stringify({ type, generation, ...args }));
      return true;
    };
    const lost = () => {
      if (pending.size) setNotice("terminalInputUnknown");
      pending.clear();
      epoch = null;
      setWriter(null);
    };
    const submit = (type: "input" | "resize", args: Record<string, unknown>) => {
      if (epoch === null || !canType()) return;
      if (pending.size >= 32) {
        if (type === "input") setNotice("terminalInputRejected");
        return;
      }
      if (send(type, { ...args, epoch, seq: sequence + 1 })) pending.add(++sequence);
      else {
        if (type === "input") setNotice("terminalInputRejected");
        socket?.close();
      }
    };
    const resize = () => {
      if (!canType() || epoch === null || applying) return;
      const size = fit.proposeDimensions();
      if (!size) return;
      const cols = Math.min(300, Math.max(20, size.cols));
      const rows = Math.min(120, Math.max(5, size.rows));
      if (cols !== terminal.cols || rows !== terminal.rows) submit("resize", { cols, rows });
    };
    actions.current = {
      take: () => { if (send("acquire")) setNotice("terminalWriterPending"); },
      release: () => { if (epoch !== null && send("release", { epoch })) lost(); },
      resize,
    };
    const input = terminal.onData(text => {
      // xterm also emits onData for some parser replies. Only the live Runner
      // can answer terminal queries.
      if (applying) return;
      if (new TextEncoder().encode(text).length > 4096) {
        setNotice("terminalInputRejected");
        return;
      }
      submit("input", { text });
    });
    const observer = new ResizeObserver(resize);
    observer.observe(element);
    const renewal = setInterval(() => {
      if (epoch !== null && !send("renew", { epoch })) socket?.close();
    }, 1000);

    const ack = (seq: number) => {
      rendered = seq;
      setReady(true);
      setPopulated(true);
      if (!send("ack", { seq })) socket?.close();
    };
    const paint = (current: WebSocket, seq: number, bytes: Uint8Array) => {
      applying = true;
      const operation = ++application;
      terminal.write(bytes, () => {
        if (disposed || operation !== application) return;
        applying = false;
        rendered = seq;
        if (current === socket && current.readyState === WebSocket.OPEN) ack(seq);
      });
    };
    const connect = () => {
      const url = new URL(`/api${endpoint}/stream`, location.href);
      url.protocol = location.protocol === "https:" ? "wss:" : "ws:";
      url.searchParams.set("locale", currentLocale());
      const current = new WebSocket(url);
      socket = current;
      observedPhase = undefined;
      current.onopen = () => {
        if (current !== socket || disposed) return;
        setOnline(true);
        setDisconnected(false);
        send("subscribe", { after: rendered ?? null });
      };
      current.onmessage = event => {
        if (disposed || current !== socket) return;
        try {
          const frame = JSON.parse(event.data) as Frame;
          if (frame.generation !== generation) { current.close(); return; }
          switch (frame.type) {
            case "state": {
              const prior = observedPhase;
              observedPhase = frame.phase;
              if (frame.phase !== "running") { lost(); setReady(false); }
              else if (prior && prior !== "running") send("subscribe", { after: rendered ?? null });
              else if (rendered !== undefined) setReady(true);
              callbacks(frame);
              retry = 250;
              break;
            }
            case "history_changed": callbacks(frame); break;
            case "revoked":
              revoked = true;
              ++application;
              terminal.clear();
              terminal.reset();
              callbacks(frame);
              current.close();
              break;
            case "writer_state":
              if (epoch !== frame.epoch) {
                lost();
                epoch = frame.epoch;
                sequence = 0;
                setWriter(epoch);
                if (epoch !== null) { setNotice(""); resize(); }
              }
              if (frame.epoch === null) setNotice(previous =>
                previous === "terminalWriterPending" ? "terminalOccupied" : previous);
              break;
            case "input_result":
              if (frame.epoch === epoch) {
                pending.delete(frame.seq);
                if (frame.status === "unknown") { lost(); setNotice("terminalInputUnknown"); }
                if (frame.status === "rejected") setNotice("terminalInputRejected");
              }
              break;
            case "gap":
              snapshot = undefined;
              rendered = undefined;
              setReady(false);
              break;
            case "snapshot": {
              if (frame.part === 0) snapshot = { seq: frame.seq, parts: frame.parts, bytes: [], size: 0 };
              if (!snapshot || snapshot.seq !== frame.seq || snapshot.parts !== frame.parts ||
                  snapshot.bytes.length !== frame.part || frame.parts < 1 || frame.part >= frame.parts ||
                  snapshot.size + frame.bytes.length > 2 * 1024 * 1024) {
                rendered = undefined;
                current.close();
                break;
              }
              snapshot.bytes.push(Uint8Array.from(frame.bytes));
              snapshot.size += frame.bytes.length;
              if (snapshot.bytes.length === snapshot.parts) {
                const bytes = new Uint8Array(snapshot.size);
                let offset = 0;
                for (const part of snapshot.bytes) { bytes.set(part, offset); offset += part.length; }
                snapshot = undefined;
                if (bytes.length < 5) { current.close(); break; }
                const size = new DataView(bytes.buffer);
                terminal.resize(size.getUint16(0, true), size.getUint16(2, true));
                terminal.reset();
                terminal.clear();
                paint(current, frame.seq, bytes.subarray(4));
              }
              break;
            }
            case "output":
            case "resize":
              if (rendered === undefined || frame.seq !== rendered + 1) {
                current.close();
              } else if (frame.type === "output") {
                paint(current, frame.seq, Uint8Array.from(frame.bytes));
              } else {
                terminal.resize(frame.cols, frame.rows);
                ack(frame.seq);
              }
              break;
          }
        } catch {
          current.close();
        }
      };
      current.onclose = () => {
        if (disposed || current !== socket) return;
        if (applying) {
          ++application;
          rendered = undefined;
        }
        lost();
        setOnline(false);
        setDisconnected(true);
        setReady(false);
        snapshot = undefined;
        if (!revoked) {
          timer = setTimeout(connect, retry);
          retry = Math.min(retry * 2, 8000);
        }
      };
    };
    connect();
    return () => {
      disposed = true;
      clearTimeout(timer);
      clearInterval(renewal);
      socket?.close();
      observer.disconnect();
      input.dispose();
      terminal.dispose();
      surface.current = null;
      actions.current = null;
    };
  }, [endpoint, generation]);

  useEffect(() => {
    if (mount.current && surface.current) surface.current.terminal.options.theme = terminalTheme(mount.current, palette);
  }, [palette, theme]);
  useEffect(() => { if (active) actions.current?.resize(); }, [active]);

  return <section hidden={!active} className="min-h-0 min-w-0 flex-1 overflow-hidden" aria-label={t("terminalView")}>
    <div className="flex h-full min-w-0 flex-col gap-2 p-2">
      <div className="flex flex-wrap items-center gap-2">
        <Button ref={escape} type="button" variant="outline" className="min-h-11"
          onClick={() => surface.current?.terminal.focus()}>{t("terminalFocus")}</Button>
        {writable && writer === null && <Button type="button" className="min-h-11"
          disabled={!online || !ready || phase !== "running"} onClick={() => actions.current?.take()}>{t("terminalTake")}</Button>}
        {writable && writer !== null && <Button type="button" variant="outline" className="min-h-11"
          onClick={() => actions.current?.release()}>{t("terminalRelease")}</Button>}
        <span role="status">{t(disconnected && phase === "running" ? "terminalOffline" :
          writer !== null ? "terminalWriter" : notice || "terminalReadOnly")}</span>
        {notice && (writer !== null || disconnected && phase === "running") && <span role="status">{t(notice)}</span>}
      </div>
      <p className="text-sm text-muted-foreground">{t("terminalKeyboardHelp")}</p>
      <div className="min-h-0 min-w-0 flex-1 overflow-auto rounded-lg border bg-card p-2"
        role="region" aria-label={t("terminalScroll")} tabIndex={0}>
        {!populated && phase === "running" && <p role="status">{t("terminalLoading")}</p>}
        <div ref={mount} className="h-full min-h-0 min-w-0 focus-within:ring-2 focus-within:ring-ring" />
      </div>
    </div>
  </section>;
}
