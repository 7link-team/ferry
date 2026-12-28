import { useUpdateGuard } from "../../shared/api/updateSafety";
import { usePhone } from "../../shared/ui/use-phone";
import {
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type KeyboardEvent,
} from "react";
import {
  AtSign,
  ChevronDown,
  Grip,
  Mic,
  Paperclip,
  Reply,
  Square,
  X,
  Plus,
  Send,
  Clock,
} from "lucide-react";
import { api, errorText } from "../../shared/api/api";
import { sessionGeneration } from "../../shared/api/session";
import { randomUUID } from "../../shared/uuid";
import {
  cancelConversationUpload, fileUploadPath, pendingUploads, readConversationUpload, rememberUpload,
  uncertainUpload, uploadConversationFile,
} from "./file-uploads";
import { commonText } from "../../shared/i18n/i18n";
import { AutoForm } from "../../shared/forms/auto-form";
import { Button } from "../../shared/ui/button";
import {
  DropdownMenu,
  DropdownMenuTrigger,
  DropdownMenuContent,
  DropdownMenuRadioGroup,
  DropdownMenuRadioItem,
  DropdownMenuItem,
  DropdownMenuSeparator,
  DropdownMenuSub,
  DropdownMenuSubTrigger,
  DropdownMenuSubContent,
} from "../../shared/ui/dropdown-menu";
import { conversationText as t } from "./resource-config";
import type { Attachment } from "./AttachmentView";
import { composerQueueAction, type QueueAction } from "./conversation-queue";
import {
  mentionAt,
  mentionRanges,
  selectMentionDeletion,
  MentionSuggestions,
  type MentionToken,
  type MentionOption,
} from "./MentionSuggestions";
export interface ComposerDraft {
  prompt: string;
  attachments: Attachment[];
  targets?: string[];
  mentions?: string[];
  reply_to?: string;
}
function saved(key: string, fallback: string) {
  try {
    return localStorage.getItem(key) ?? fallback;
  } catch {
    return fallback;
  }
}
function remember(key: string, value: string) {
  try {
    localStorage.setItem(key, value);
  } catch {
    /* Optional local preference. */
  }
}
export function Composer({
  endpoint,
  messageId = "conversation-message",
  uploadOwner,
  draft,
  onChange,
  onSend,
  disabled,
  sendDisabled = false,
  textOnly = false,
  busy,
  current,
  steers = false,
  onStop,
  group: groupConversation,
  agents,
  people = [],
  reply,
  onCancelReply,
  queue,
  serverQueue,
  queueEditor = false,
  editWhileSending = false,
}: {
  serverQueue?: {
    canSteer: boolean;
    canSteerHead: boolean;
    headSteerReason?: string | undefined;
    onAction: (action: QueueAction) => void;
    onHead: () => void;
  } | undefined;
  queueEditor?: boolean;
  editWhileSending?: boolean;
  /** A private message waiting for the running reply to finish. */
  queue?: { state: "waiting" | "paused"; onCancel: () => void; onSendNow: () => void } | undefined;
  reply?: { name: string; text: string } | undefined;
  onCancelReply?: () => void;
  endpoint: string;
  messageId?: string;
  uploadOwner?: string | undefined;
  draft: ComposerDraft;
  onChange: (value: ComposerDraft) => void;
  onSend: () => Promise<void>;
  disabled: boolean;
  sendDisabled?: boolean;
  textOnly?: boolean;
  busy: boolean;
  current?: { state: string } | undefined;
  steers?: boolean;
  onStop: () => void;
  group: boolean;
  agents: { id: string; name: string; state: string }[];
  people?: { id: string; name: string }[];
}) {
  const group = groupConversation && !textOnly;
  const phone = usePhone();
  const [error, setError] = useState("");
  /** Files still uploading, by a key per file; each joins the draft as soon as it is in. */
  const [uploads, setUploads] = useState<{ key: string; name: string }[]>([]);
  const cancelledUploads = useRef(new Set<string>());
  const startedUploads = useRef(new Map<string, AbortSignal>());
  const journal = uploadOwner && !textOnly && !queueEditor ? `ui.chat.uploads:${uploadOwner}:${endpoint}` : undefined;
  const uploading = uploads.length > 0;
  const [mode, setMode] = useState(() => saved("ui.chat.sendKey", "enter"));
  const [workingKey, setWorkingKey] = useState<QueueAction>(() =>
    saved("ui.chat.workingSendKey", "queue") === "steer" ? "steer" : "queue");
  const [sendMenu, setSendMenu] = useState(false);
  const longPress = useRef<ReturnType<typeof setTimeout> | undefined>(undefined);
  const touch = useRef<{ x: number; y: number } | undefined>(undefined);
  const held = useRef(false);
  const composing = useRef(false);
  const endPress = () => { clearTimeout(longPress.current); touch.current = undefined; };
  useEffect(() => () => clearTimeout(longPress.current), []);
  const [height, setHeight] = useState(() =>
    Math.min(
      360,
      Math.max(80, Number(saved("ui.chat.composerHeight", "112")) || 112),
    ),
  );
  const [dragging, setDragging] = useState(false);
  const [mention, setMention] = useState<MentionToken | null>(null);
  const [activeMention, setActiveMention] = useState(0);
  const dismissedMention = useRef("");
  const removedMentions = useRef(new Map<string, MentionOption>());
  const [recording, setRecording] = useState(false);
  const fileInput = useRef<HTMLInputElement>(null);
  const textarea = useRef<HTMLTextAreaElement>(null);
  const focusAfterMenu = useRef(false);
  useLayoutEffect(() => {
    const input = textarea.current;
    if (!input) return;
    let frame = 0;
    let width = input.clientWidth;
    const fit = () => {
      if (!draft.prompt) { input.style.setProperty("--mobile-composer-height", "44px"); return; }
      input.style.setProperty("--mobile-composer-height", "0px");
      input.style.setProperty("--mobile-composer-height", `${input.scrollHeight}px`);
    };
    const schedule = () => { cancelAnimationFrame(frame); frame = requestAnimationFrame(fit); };
    const observer = typeof ResizeObserver === "undefined" ? undefined : new ResizeObserver(entries => {
      const next = entries[0]?.contentRect.width ?? width;
      if (next !== width) { width = next; schedule(); }
    });
    fit(); observer?.observe(input); window.addEventListener("resize", schedule);
    return () => { cancelAnimationFrame(frame); observer?.disconnect(); window.removeEventListener("resize", schedule); };
  }, [draft.prompt]);
  const pendingSelection = useRef<number | null>(null);
  useLayoutEffect(() => {
    if (pendingSelection.current === null || !textarea.current) return;
    const caret = pendingSelection.current;
    pendingSelection.current = null;
    textarea.current.focus();
    textarea.current.setSelectionRange(caret, caret);
  });
  const recorder = useRef<MediaRecorder | null>(null);
  const disposed = useRef(false);
  const resizing = useRef<{ y: number; height: number } | null>(null);
  const latest = useRef(draft);
  latest.current = draft;
  useEffect(() => {
    removedMentions.current.clear();
  }, [endpoint]);
  useEffect(() => {
    disposed.current = false;
    return () => {
      disposed.current = true;
      const r = recorder.current;
      if (r?.state === "recording") r.stop();
      r?.stream.getTracks().forEach((track) => track.stop());
    };
  }, []);
  // Typing, attaching and mentioning stay available while an agent replies.
  // Only sending waits for the uploads to finish.
  useUpdateGuard(() => !!(busy || current || recording || uploading || draft.prompt || draft.attachments.length || draft.reply_to || draft.targets?.length || draft.mentions?.length));
  const locked = disabled || busy;
  const sendLocked = locked || sendDisabled || uploading;
  const workingQueue = !!serverQueue && !!current;
  const hasInput = !!(draft.prompt.trim() || (!textOnly && draft.attachments.length));
  const queues = workingQueue ? workingKey === "queue" || !serverQueue.canSteer : !group && !!current && !steers;
  const sendLabel = queueEditor ? t("queueSave") : workingQueue ? t(queues ? "queueAction" : "queueSteer") : steers ? t("steerSend") : queues
    ? t(mode === "enter" ? "queueWithEnter" : "queueWithCtrlEnter")
    : t(mode === "enter" ? "sendWithEnter" : "sendWithCtrlEnter");
  const recoverUploads = useRef<() => void>(() => {});
  recoverUploads.current = () => {
    if (!journal) return;
    const account = sessionGeneration(uploadOwner);
    void Promise.allSettled(Object.entries(pendingUploads(journal)).map(async ([id, state]) => {
      if (disposed.current || account.aborted || startedUploads.current.has(id)) return;
      startedUploads.current.set(id, account);
      const path = fileUploadPath(endpoint, id);
      try {
        if (state === "cancel") {
          await cancelConversationUpload(path, account);
        } else {
          const receipt = await readConversationUpload(path, account);
          if (disposed.current || account.aborted) return;
          if (receipt.state === "uploaded") {
            changeAttachments(files => files.some(file => file.file_id === receipt.attachment.file_id)
              ? files : [...files, receipt.attachment]);
          } else if (receipt.state === "missing") {
            // The browser no longer has the selected bytes. Fence any request
            // that was still finishing when this page was reloaded.
            await cancelConversationUpload(path, account);
          }
        }
        rememberUpload(journal, id);
      } catch (cause) {
        if (!disposed.current && !account.aborted) setError(errorText(cause));
      } finally {
        startedUploads.current.delete(id);
      }
    }));
  };
  useEffect(() => {
    const recover = () => recoverUploads.current();
    recover();
    window.addEventListener("online", recover);
    return () => window.removeEventListener("online", recover);
  }, [journal]);

  async function attach(files: File[]) {
    if (textOnly || !files.length || locked || recording) return;
    setError("");
    const keys = files.map((file) => track(file.name));
    for (const [index, file] of files.entries()) await upload(file, keys[index]!);
  }
  /** Shows a file as uploading until `upload` finishes it. */
  function track(name: string) {
    const key = randomUUID();
    setUploads((current) => [...current, { key, name }]);
    return key;
  }
  function cancelUpload(key: string) {
    cancelledUploads.current.add(key);
    setUploads(current => current.filter(upload => upload.key !== key));
    const signal = startedUploads.current.get(key);
    if (signal) {
      rememberUpload(journal, key, "cancel");
      void cancelConversationUpload(fileUploadPath(endpoint, key), signal)
        .then(() => rememberUpload(journal, key))
        .catch(cause => { if (!disposed.current && !signal.aborted) setError(errorText(cause)); });
    }
  }
  function deleteAttachment(fileId: string) {
    return api(endpoint + "/files/" + encodeURIComponent(fileId), { method: "DELETE" });
  }
  /** Uploads one file and adds it to the draft as soon as it is in. */
  async function upload(file: File, key = track(file.name)) {
    const signal = sessionGeneration(uploadOwner);
    const stopped = () => disposed.current || signal.aborted || cancelledUploads.current.has(key);
    try {
      if (stopped()) return;
      startedUploads.current.set(key, signal);
      rememberUpload(journal, key, "upload");
      const { attachment, legacy } = await uploadConversationFile(endpoint, key, file, stopped, signal);
      if (stopped()) {
        if (!signal.aborted) {
          if (legacy && attachment.file_id) await deleteAttachment(attachment.file_id);
          if (!legacy && !cancelledUploads.current.has(key)) {
            rememberUpload(journal, key, "cancel");
            await cancelConversationUpload(fileUploadPath(endpoint, key), signal);
            rememberUpload(journal, key);
          }
        }
        return;
      }
      changeAttachments(files => [...files, attachment]);
      rememberUpload(journal, key);
    } catch (cause) {
      if (!stopped()) {
        if (!uncertainUpload(cause)) rememberUpload(journal, key);
        setError(errorText(cause));
      }
    } finally {
      startedUploads.current.delete(key);
      cancelledUploads.current.delete(key);
      if (!disposed.current) setUploads((current) => current.filter((u) => u.key !== key));
    }
  }
  function changeAttachments(update: (files: Attachment[]) => Attachment[]) {
    const next = { ...latest.current, attachments: update(latest.current.attachments) };
    latest.current = next;
    onChange(next);
  }
  async function remove(index: number) {
    const a = draft.attachments[index];
    if (!a) return;
    setError("");
    try {
      if (a.file_id && !queueEditor) await deleteAttachment(a.file_id);
      if (!disposed.current) changeAttachments(files => files.filter(file =>
        a.file_id ? file.file_id !== a.file_id : file !== a));
    } catch (cause) {
      if (!disposed.current) setError(errorText(cause));
    }
  }
  async function toggleRecording() {
    const current = recorder.current;
    if (current?.state === "recording") {
      current.stop();
      return;
    }
    if (
      !navigator.mediaDevices?.getUserMedia ||
      typeof MediaRecorder === "undefined"
    ) {
      setError(t("recordingUnsupported"));
      return;
    }
    let acquired: MediaStream | undefined;
    try {
      const stream = await navigator.mediaDevices.getUserMedia({ audio: true });
      acquired = stream;
      if (disposed.current) {
        stream.getTracks().forEach((t) => t.stop());
        return;
      }
      const mime = ["audio/webm", "audio/ogg", "audio/mp4"].find((m) =>
        MediaRecorder.isTypeSupported(m),
      );
      const r = new MediaRecorder(
        stream,
        mime ? { mimeType: mime } : undefined,
      );
      recorder.current = r;
      const chunks: Blob[] = [];
      let failed = false;
      r.ondataavailable = (e) => {
        chunks.push(e.data);
      };
      r.onstop = () => {
          stream.getTracks().forEach((t) => t.stop());
        recorder.current = null;
        if (disposed.current) return;
        setRecording(false);
        if (failed) {
          setError(t("recordingFailed"));
          return;
        }
        const type = r.mimeType.split(";")[0] || "audio/webm",
          ext = type.includes("mp4")
            ? "m4a"
            : type.includes("ogg")
              ? "ogg"
              : "webm";
        const file = new File(chunks, `voice-${Date.now()}.${ext}`, { type });
        // Recording has stopped; upload through the same policy-controlled file endpoint.
        void upload(file);
      };
      r.onerror = () => {
        failed = true;
        setError(t("recordingFailed"));
        if (r.state !== "inactive") r.stop();
      };
      r.start(1000);
      setRecording(true);
      setError("");

    } catch {
      acquired?.getTracks().forEach((track) => track.stop());
      recorder.current = null;
      setRecording(false);
      setError(t("microphoneDenied"));
    }
  }
  const targets = draft.targets ?? [];
  const mentions = draft.mentions ?? [];
  const mentionQuery = mention?.query.toLocaleLowerCase() ?? "";
  const participants = [
    ...agents.map((a) => ({ ...a, human: false })),
    ...people.map((p) => ({ ...p, state: "active", human: true })),
  ];
  const mentionOptions = participants.filter((a) =>
    a.name.toLocaleLowerCase().includes(mentionQuery),
  );
  const selectedParticipants = participants.filter((a) =>
    (a.human ? mentions : targets).includes(a.id),
  );
  useEffect(() => {
    const input = textarea.current;
    if (!input || !group || locked || recording) return;
    const before = (event: InputEvent) => {
      if (
        !event.isComposing &&
        ["deleteContentBackward", "deleteContentForward"].includes(
          event.inputType,
        )
      )
        selectMentionDeletion(
          input,
          selectedParticipants,
          event.inputType === "deleteContentBackward",
        );
    };
    input.addEventListener("beforeinput", before);
    return () => input.removeEventListener("beforeinput", before);
  });
  function changePrompt(prompt: string, inputType?: string) {
    if (!group) {
      onChange({ ...draft, prompt });
      return;
    }
    const previous = mentionRanges(draft.prompt, selectedParticipants);
    const remaining = mentionRanges(prompt, selectedParticipants);
    const key = (a: MentionOption) => `${a.human}/${a.id}`;
    const removed = previous
      .filter((r) => !remaining.some((n) => key(n.option) === key(r.option)))
      .map((r) => r.option);
    for (const option of removed)
      removedMentions.current.set(key(option), option);
    const restored =
      inputType === "historyUndo" || inputType === "historyRedo"
        ? mentionRanges(
            prompt,
            participants.filter((a) => removedMentions.current.has(key(a))),
          )
            .map((r) => r.option)
            .filter((a) => a.state === "active")
        : [];
    onChange({
      ...draft,
      prompt,
      targets: [
        ...new Set([
          ...targets.filter(
            (id) => !removed.some((a) => !a.human && a.id === id),
          ),
          ...restored.filter((a) => !a.human).map((a) => a.id),
        ]),
      ],
      mentions: [
        ...new Set([
          ...mentions.filter(
            (id) => !removed.some((a) => a.human && a.id === id),
          ),
          ...restored.filter((a) => a.human).map((a) => a.id),
        ]),
      ],
    });
  }
  const effectiveMention =
    mentionOptions[activeMention]?.state === "active"
      ? activeMention
      : mentionOptions.findIndex((a) => a.state === "active");
  function toggleAgent(id: string) {
    removedMentions.current.delete(`false/${id}`);
    onChange({
      ...draft,
      targets: targets.includes(id)
        ? targets.filter((v) => v !== id)
        : [...targets, id],
    });
  }
  function updateMention(input: HTMLTextAreaElement, changed = false) {
    if (!group || locked || recording) return;
    const token = mentionAt(
      input.value,
      input.selectionStart,
      input.selectionEnd,
    );
    if (changed) dismissedMention.current = "";
    setMention(
      token && JSON.stringify(token) !== dismissedMention.current
        ? token
        : null,
    );
    if (changed || token?.query !== mention?.query) setActiveMention(0);
  }
  function dismissMention() {
    dismissedMention.current = JSON.stringify(mention);
    setMention(null);
  }
  function pickAgent(a: MentionOption) {
    if (!mention || a.state !== "active") return;
    const after = draft.prompt.slice(mention.end).replace(/^[^\s@]*/u, "");
    const prefix = draft.prompt.slice(0, mention.start) + `@${a.name}`;
    pendingSelection.current = prefix.length + 1;
    onChange({
      ...draft,
      prompt: prefix + (after.startsWith(" ") ? "" : " ") + after,
      ...(a.human
        ? { mentions: mentions.includes(a.id) ? mentions : [...mentions, a.id] }
        : { targets: targets.includes(a.id) ? targets : [...targets, a.id] }),
    });
    setMention(null);
  }
  function openMentions() {
    const input = textarea.current;
    if (!input) return;
    const start = input.selectionStart,
      end = input.selectionEnd;
    const existing = mentionAt(draft.prompt, start, end);
    dismissedMention.current = "";
    if (existing) {
      setMention(existing);
      input.focus();
      return;
    }
    const insert = `${start && !/\s$/.test(draft.prompt.slice(0, start)) ? " " : ""}@`;
    const prompt =
      draft.prompt.slice(0, start) + insert + draft.prompt.slice(end);
    pendingSelection.current = start + insert.length;
    onChange({
      ...draft,
      prompt,
    });
    setActiveMention(0);
    setMention(mentionAt(prompt, start + insert.length));
  }
  function keyDown(e: KeyboardEvent<HTMLTextAreaElement>) {
    if (composing.current || e.nativeEvent.isComposing || e.keyCode === 229) return;
    if (workingQueue && e.key === "Enter" && !e.shiftKey) {
      const action = composerQueueAction(mode, workingKey, true, e);
      if (action) {
        e.preventDefault();
        if (!sendLocked && !recording) {
          if (hasInput) serverQueue.onAction(action);
          else if ((e.ctrlKey || e.metaKey) && (mode === "enter" ? !e.altKey : e.altKey)) serverQueue.onHead();
        }
        return;
      }
    }
    if (
      group &&
      !locked &&
      !recording &&
      !e.ctrlKey &&
      !e.metaKey &&
      !e.altKey &&
      (e.key === "Backspace" || e.key === "Delete")
    ) {
      selectMentionDeletion(
        e.currentTarget,
        selectedParticipants,
        e.key === "Backspace",
      );
      return;
    }
    if (e.key === "Escape") {
      if (mention) e.preventDefault();
      dismissMention();
      return;
    }
    if (
      mention &&
      !locked &&
      !e.ctrlKey &&
      !e.metaKey &&
      !e.altKey &&
      !e.shiftKey
    ) {
      if (e.key === "ArrowDown" || e.key === "ArrowUp") {
        e.preventDefault();
        const available = mentionOptions
          .map((a, i) => (a.state === "active" ? i : -1))
          .filter((i) => i >= 0);
        const index = available.indexOf(effectiveMention),
          delta = e.key === "ArrowDown" ? 1 : -1;
        setActiveMention(
          available[(index + delta + available.length) % available.length] ?? 0,
        );
        return;
      }
      if (e.key === "Enter") {
        e.preventDefault();
        const option = mentionOptions[effectiveMention];
        if (option) pickAgent(option);
        return;
      }
    }
    if (
      e.key !== "Enter" ||
      e.nativeEvent.isComposing ||
      e.keyCode === 229 ||
      e.altKey
    )
      return;
    if (e.shiftKey) return;
    const modifier = e.ctrlKey || e.metaKey;
    const send = mode === "enter" ? !modifier : modifier;
    if (send) {
      e.preventDefault();
      if (
        !sendLocked &&
        !recording &&
        (draft.prompt.trim() || draft.attachments.length)
      )
        void onSend();
    } else if (modifier) {
      e.preventDefault();
      const node = e.currentTarget;
      const start = node.selectionStart,
        end = node.selectionEnd;
      pendingSelection.current = start + 1;
      changePrompt(
        draft.prompt.slice(0, start) + "\n" + draft.prompt.slice(end),
      );
    }
  }
  function setComposerHeight(value: number) {
    const h = Math.round(
      Math.max(80, Math.min(value, Math.min(440, window.innerHeight * 0.45))),
    );
    setHeight(h);
    remember("ui.chat.composerHeight", String(h));
  }
  const changeSendMode = (value: string) => { setMode(value); remember("ui.chat.sendKey", value); };
  const workingKeyMenu = (
    <DropdownMenuSub>
      <DropdownMenuSubTrigger className="min-h-11">{t("queueWorkingKey")}</DropdownMenuSubTrigger>
      <DropdownMenuSubContent><DropdownMenuRadioGroup value={workingKey} onValueChange={value => {
        const next = value === "steer" ? "steer" : "queue";
        setWorkingKey(next);
        remember("ui.chat.workingSendKey", next);
      }}>
        <DropdownMenuRadioItem className="min-h-11" value="queue">{t("queueAction")}</DropdownMenuRadioItem>
        <DropdownMenuRadioItem className="min-h-11" value="steer">{t("queueSteer")}</DropdownMenuRadioItem>
      </DropdownMenuRadioGroup></DropdownMenuSubContent>
    </DropdownMenuSub>
  );
  return (
    <AutoForm
      onSubmit={(e) => {
        e.preventDefault();
        if (composing.current) return;
        if (!sendLocked && !recording && hasInput) {
          if (workingQueue) serverQueue.onAction(workingKey);
          else void onSend();
        }
      }}
      className="mx-auto w-full max-w-4xl shrink-0 space-y-2"
    >
      <div
        data-conversation-composer
        className={`relative isolate overflow-hidden rounded-xl border bg-background shadow-sm transition-colors focus-within:border-ring focus-within:ring-1 focus-within:ring-ring/20 ${dragging ? "border-primary bg-muted" : "border-input"}`}
        onDragOver={(e) => {
          if (!textOnly && !locked) {
            e.preventDefault();
            setDragging(true);
          }
        }}
        onDragLeave={(e) => {
          if (!e.currentTarget.contains(e.relatedTarget as Node))
            setDragging(false);
        }}
        onDrop={(e) => {
          e.preventDefault();
          setDragging(false);
          void attach(Array.from(e.dataTransfer.files));
        }}
      >
        {!queueEditor && <div
          role="slider"
          tabIndex={0}
          aria-label={t("resizeComposer")}
          aria-orientation="vertical"
          aria-valuemin={80}
          aria-valuemax={Math.min(440, window.innerHeight * 0.45)}
          aria-valuenow={height}
          className="absolute right-1 top-1 z-10 hidden size-7 touch-none cursor-ns-resize items-center justify-center rounded text-muted-foreground hover:bg-muted focus-visible:outline-2 focus-visible:outline-ring md:flex [@media(max-height:500px)]:hidden"
          onPointerDown={(e) => {
            e.preventDefault();
            resizing.current = { y: e.clientY, height };
            e.currentTarget.setPointerCapture(e.pointerId);
          }}
          onPointerMove={(e) => {
            if (resizing.current)
              setComposerHeight(
                resizing.current.height + resizing.current.y - e.clientY,
              );
          }}
          onPointerUp={() => {
            resizing.current = null;
          }}
          onPointerCancel={() => {
            resizing.current = null;
          }}
          onKeyDown={(e) => {
            if (e.key === "ArrowUp" || e.key === "ArrowDown") {
              e.preventDefault();
              setComposerHeight(height + (e.key === "ArrowUp" ? 24 : -24));
            }
          }}
        >
          <Grip className="size-3.5" />
        </div>}
        {reply && (
          <div data-conversation-reply className="m-2 mr-9 flex min-w-0 items-center gap-2 rounded-lg border-l-2 border-primary bg-muted/70 pl-3">
            <Reply aria-hidden="true" className="size-4 shrink-0 text-primary" />
            <div className="min-w-0 flex-1 py-2 text-sm">
              <p className="truncate font-medium text-primary">{t("replyingTo")} {reply.name}</p>
              <p className="line-clamp-2 whitespace-pre-wrap break-words text-muted-foreground">{reply.text}</p>
            </div>
            <Button type="button" size="icon" variant="ghost" className="size-11 shrink-0" aria-label={t("cancelReply")} onClick={onCancelReply}>
              <X className="size-4" />
            </Button>
          </div>
        )}
        <label htmlFor={messageId} className="sr-only">
          {t("prompt")}
        </label>
        <textarea
          ref={textarea}
          rows={1}
          id={messageId}
          value={draft.prompt}
          disabled={(editWhileSending ? disabled : locked) || recording}
          style={{ height: queueEditor ? 80 : height }}
          // Phones keep the placeholder on one line; the @ hint is for wider screens.
          placeholder={t(group && !phone ? "groupPlaceholder" : "messagePlaceholder")}
          onKeyDown={keyDown}
          role={group ? "combobox" : undefined}
          aria-haspopup={group ? "listbox" : undefined}
          aria-autocomplete={group ? "list" : undefined}
          aria-expanded={group ? !!mention : undefined}
          aria-controls={mention ? "conversation-mention-options" : undefined}
          aria-activedescendant={
            mention && mentionOptions[effectiveMention]
              ? `conversation-mention-${effectiveMention}`
              : undefined
          }
          onSelect={(e) => updateMention(e.currentTarget)}
          onBlur={dismissMention}
          onCompositionStart={() => { composing.current = true; setMention(null); }}
          onCompositionEnd={(e) => { composing.current = false; updateMention(e.currentTarget, true); }}
          onCut={(e) => {
            if (
              group &&
              !locked &&
              !recording &&
              e.currentTarget.selectionStart !== e.currentTarget.selectionEnd
            )
              selectMentionDeletion(
                e.currentTarget,
                selectedParticipants,
                true,
              );
          }}
          onChange={(e) => {
            changePrompt(
              e.target.value,
              (e.nativeEvent as InputEvent).inputType,
            );
            if (!(e.nativeEvent as InputEvent).isComposing)
              updateMention(e.target, true);
          }}
          onPaste={(e) => {
            const files = Array.from(e.clipboardData.files);
            if (!textOnly && files.length) {
              e.preventDefault();
              void attach(files);
            }
          }}
          className="block min-h-20 max-h-[45dvh] w-full resize-none border-0 bg-transparent px-3 py-3 pr-9 text-sm leading-6 shadow-none outline-none focus:ring-0 disabled:opacity-50 [@media(max-height:500px)]:min-h-8 [@media(max-height:500px)]:max-h-8 [@media(max-height:500px)]:py-1"
        />
        {!textOnly && !!draft.attachments.length && (
          <div data-composer-attachments className="flex max-h-36 flex-wrap gap-2 overflow-auto px-3 pb-3">
            {draft.attachments.map((a, i) => (
              <div
                key={a.file_id ?? i}
                className="flex min-w-0 max-w-full items-center gap-1 rounded-md border bg-muted/40 py-1 pl-2 text-xs"
              >
                <Paperclip className="size-3 shrink-0" />
                <span className="max-w-48 truncate">{a.name}</span>
                <Button
                  size="icon"
                  type="button"
                  variant="ghost"
                  className={queueEditor ? "size-11" : "size-6"}
                  disabled={locked || recording}
                  aria-label={`${t("remove")} ${a.name}`}
                  onClick={() => void remove(i)}
                >
                  <X className="size-3" />
                </Button>
              </div>
            ))}
          </div>
        )}
        {group && (
          <div data-composer-recipients className="flex flex-wrap gap-1 px-3 pb-2">
            {agents
              .filter((a) => targets.includes(a.id))
              .map((a) => (
                <Button
                  key={a.id}
                  type="button"
                  size="sm"
                  variant="secondary"
                  className="min-w-0 max-w-full"
                  disabled={locked}
                  onClick={() => toggleAgent(a.id)}
                >
                  <span className="truncate" title={a.name}>
                    @{a.name}
                  </span>
                  <X className="size-3 shrink-0" />
                </Button>
              ))}
            {people
              .filter((p) => mentions.includes(p.id))
              .map((p) => (
                <Button
                  key={p.id}
                  type="button"
                  size="sm"
                  variant="secondary"
                  className="min-w-0 max-w-full"
                  disabled={locked}
                  onClick={() => {
                    removedMentions.current.delete(`true/${p.id}`);
                    onChange({
                      ...draft,
                      mentions: mentions.filter((id) => id !== p.id),
                    });
                  }}
                >
                  <span className="truncate" title={p.name}>
                    @{p.name}
                  </span>
                  <X className="size-3 shrink-0" />
                </Button>
              ))}
          </div>
        )}
        <div
          data-composer-toolbar
          className="flex items-center gap-1 border-t border-border/50 bg-muted/20 px-2 py-1.5 [&_button]:min-h-11 [&_button]:min-w-11"
        >
          {!textOnly && <div data-composer-tools className="flex min-w-[44px] flex-1 items-center gap-1 overflow-x-auto [&>button]:size-[44px] [&>button]:shrink-0">
          <DropdownMenu>
            <DropdownMenuTrigger asChild><Button data-composer-more type="button" size="icon" variant="ghost" className="md:hidden" disabled={locked && !recording} aria-label={t("moreInputTypes")}><Plus /></Button></DropdownMenuTrigger>
            <DropdownMenuContent side="top" align="start" className="max-h-[min(24rem,var(--app-viewport-height,80dvh))] max-w-[calc(100vw-1.5rem)] overflow-y-auto" onCloseAutoFocus={event => { if (focusAfterMenu.current) { event.preventDefault(); textarea.current?.focus(); focusAfterMenu.current = false; } }}>
              <DropdownMenuItem disabled={locked || recording} onSelect={() => fileInput.current?.click()}><Paperclip />{t("attach")}</DropdownMenuItem>
              <DropdownMenuItem disabled={locked && !recording} onSelect={() => void toggleRecording()}>{recording ? <Square /> : <Mic />}{t(recording ? "stopRecording" : "recordVoice")}</DropdownMenuItem>
              {group && <DropdownMenuItem disabled={locked || recording} onSelect={() => { focusAfterMenu.current = true; openMentions(); }}><AtSign />{t("mentionAgent")}</DropdownMenuItem>}
              {current && <DropdownMenuItem disabled={busy || current.state === "stopping"} onSelect={onStop}><Square />{t("cancel")}</DropdownMenuItem>}
              <DropdownMenuSeparator />
              {serverQueue && workingKeyMenu}
              <DropdownMenuSub><DropdownMenuSubTrigger>{t("sendShortcut")}</DropdownMenuSubTrigger><DropdownMenuSubContent><DropdownMenuRadioGroup value={mode} onValueChange={changeSendMode}><DropdownMenuRadioItem value="enter">{t("enterSends")}</DropdownMenuRadioItem><DropdownMenuRadioItem value="ctrl-enter">{t("ctrlEnterSends")}</DropdownMenuRadioItem></DropdownMenuRadioGroup></DropdownMenuSubContent></DropdownMenuSub>
            </DropdownMenuContent>
          </DropdownMenu>
          <input
            ref={fileInput}
            aria-label={t("attach")}
            type="file"
            multiple
            className="sr-only"
            disabled={locked || recording}
            onChange={(e) => {
              void attach(Array.from(e.target.files ?? []));
              e.target.value = "";
            }}
          />
          <Button
            className="max-md:hidden"
            size="icon"
            type="button"
            variant="ghost"
            disabled={locked || recording}
            aria-label={t("attach")}
            title={`${t("attach")} · ${t("attachmentHelp")}`}
            onClick={() => fileInput.current?.click()}
          >
            <Paperclip />
          </Button>
          <Button
            className="max-md:hidden"
            size="icon"
            type="button"
            variant="ghost"
            disabled={locked && !recording}
            aria-label={t(recording ? "stopRecording" : "recordVoice")}
            title={t(recording ? "stopRecording" : "recordVoice")}
            onClick={() => void toggleRecording()}
          >
            {recording ? <Square className="text-destructive" /> : <Mic />}
          </Button>
          {group && (
            <Button
              className="max-md:hidden"
              size="icon"
              type="button"
              variant="ghost"
              disabled={locked}
              aria-label={t("mentionAgent")}
              onClick={openMentions}
            >
              <AtSign />
            </Button>
          )}
          </div>}
          <div className="ml-auto flex min-w-0 max-w-full shrink items-center gap-1">
            {current && (
              <Button
                className="max-md:hidden"
                type="button"
                size="icon"
                variant="outline"
                disabled={busy || current.state === "stopping"}
                aria-label={t("cancel")}
                onClick={onStop}
              >
                <Square className="size-4" />
              </Button>
            )}
            <div className="flex min-w-0 max-w-full shrink items-stretch">
              {recording && <Button data-mobile-record-stop type="button" size="icon" variant="destructive" className="md:hidden" aria-label={t("stopRecording")} onClick={() => void toggleRecording()}><Square /></Button>}
              <Button
                type="submit"
                size="sm"
                className={`h-auto min-w-[44px] flex-1 shrink whitespace-normal md:rounded-r-none text-xs disabled:opacity-100 disabled:text-primary-foreground/50 ${workingQueue || queueEditor ? "min-h-11 [overflow-wrap:anywhere]" : ""} ${recording ? "max-md:hidden" : ""}`}
                title={t(mode === "enter" ? "enterSends" : "ctrlEnterSends")}
                aria-label={sendLabel}
                onPointerDown={event => {
                  endPress();
                  held.current = false;
                  if (!workingQueue || event.pointerType !== "touch" || composing.current) return;
                  touch.current = { x: event.clientX, y: event.clientY };
                  longPress.current = setTimeout(() => {
                    held.current = true;
                    setSendMenu(true);
                  }, 400);
                }}
                onClick={event => {
                  if (held.current && event.detail > 0) event.preventDefault();
                  held.current = false;
                }}
                onPointerMove={event => {
                  const start = touch.current;
                  if (start && Math.hypot(start.x - event.clientX, start.y - event.clientY) > 10) endPress();
                }}
                onPointerUp={endPress}
                onPointerCancel={endPress}
                onPointerLeave={endPress}
                onContextMenu={event => { if (touch.current || held.current) event.preventDefault(); }}
                disabled={
                  sendLocked ||
                  recording ||
                  !hasInput
                }
              >
                {!queueEditor && <span className="md:hidden" aria-hidden="true">{queues ? <Clock /> : <Send />}</span>}
                <span className={queueEditor ? "" : "hidden md:inline"}>{sendLabel}</span>
              </Button>
              {!queueEditor && <DropdownMenu open={sendMenu} onOpenChange={setSendMenu}>
                <DropdownMenuTrigger asChild>
                  <Button
                    type="button"
                    size="sm"
                    className={`rounded-l-none border-l border-primary-foreground/25 px-2 ${workingQueue || textOnly ? "min-h-11 min-w-11" : "hidden md:inline-flex"}`}
                    aria-label={t("sendShortcut")}
                    title={t("sendShortcut")}
                  >
                    <ChevronDown className="size-3.5" />
                  </Button>
                </DropdownMenuTrigger>
                <DropdownMenuContent side="top" align="end" className="max-w-[calc(100vw-1rem)]">
                  {workingQueue && <>
                    <DropdownMenuItem className="min-h-11" disabled={!hasInput || sendLocked}
                      onSelect={() => serverQueue.onAction("queue")}>{t("queueAction")}</DropdownMenuItem>
                    <DropdownMenuItem className="min-h-11" disabled={sendLocked || (hasInput ? !serverQueue.canSteer : !serverQueue.canSteerHead)}
                      onSelect={() => hasInput ? serverQueue.onAction("steer") : serverQueue.onHead()}>{t("queueSteer")}</DropdownMenuItem>
                    {hasInput ? !serverQueue.canSteer &&
                      <p className="max-w-60 px-2 py-1 text-xs text-muted-foreground">{t("queueSteerUnavailable")}</p>
                      : serverQueue.headSteerReason &&
                      <p className="max-w-60 px-2 py-1 text-xs text-muted-foreground">{serverQueue.headSteerReason}</p>}
                    <DropdownMenuSeparator />
                  </>}
                  {serverQueue && workingKeyMenu}
                  <DropdownMenuRadioGroup
                    value={mode}
                    onValueChange={changeSendMode}
                  >
                    <DropdownMenuRadioItem value="enter">
                      {t("enterSends")}
                    </DropdownMenuRadioItem>
                    <DropdownMenuRadioItem value="ctrl-enter">
                      {t("ctrlEnterSends")}
                    </DropdownMenuRadioItem>
                  </DropdownMenuRadioGroup>
                </DropdownMenuContent>
              </DropdownMenu>}
            </div>
          </div>
        </div>
      </div>
      {group && mention && textarea.current && !locked && !recording && (
        <MentionSuggestions
          input={textarea.current}
          token={mention}
          options={mentionOptions}
          active={effectiveMention}
          selected={(a) => (a.human ? mentions : targets).includes(a.id)}
          onActive={setActiveMention}
          onPick={pickAgent}
          onDismiss={dismissMention}
        />
      )}
      {queue && (
        <div
          role="status"
          data-composer-queue={queue.state}
          className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground"
        >
          <span className="min-w-0 flex-1">
            {t(queue.state === "waiting" ? "queuedWaiting" : "queuedPaused")} {t("queueLocalOnly")}
          </span>
          {queue.state === "paused" && (
            <Button type="button" size="sm" variant="outline" disabled={sendLocked} onClick={queue.onSendNow}>
              {t("queuedSendNow")}
            </Button>
          )}
          <Button type="button" size="sm" variant="ghost" onClick={queue.onCancel}>
            {t("queuedCancel")}
          </Button>
        </div>
      )}
      {(error || recording) && (
        <p
          role={error ? "alert" : "status"}
          className={`text-xs ${error ? "text-destructive" : "text-muted-foreground"}`}
        >
          {error || t("recording")}
        </p>
      )}
      {uploading && (
        <ul className="flex flex-wrap gap-2 text-xs text-muted-foreground">
          {uploads.map(upload => (
            <li key={upload.key} className="flex max-w-full items-center gap-1">
              <span role="status" className="truncate">
                {commonText("conversations:uploadingFiles", { names: upload.name })}
              </span>
              <Button type="button" variant="ghost" className="size-11 shrink-0 p-0"
                aria-label={`${t("cancel")} ${upload.name}`} onClick={() => cancelUpload(upload.key)}>
                <X />
              </Button>
            </li>
          ))}
        </ul>
      )}
    </AutoForm>
  );
}
