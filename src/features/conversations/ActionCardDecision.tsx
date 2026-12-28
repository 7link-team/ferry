import { useId, useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";
import { api, errorText } from "../../shared/api/api";
import { sessionGeneration } from "../../shared/api/session";
import { AutoForm } from "../../shared/forms/auto-form";
import { Button } from "../../shared/ui/button";
import { InlineAlert } from "../../shared/ui/inline-alert";

type Props = {
  endpoint: string;
  canCreate: boolean;
  canFeedback: boolean;
  busy: boolean;
  onDecision: (submit: boolean) => void;
};

export function ActionCardDecision({ endpoint, canCreate, canFeedback, busy, onDecision }: Props) {
  const { t } = useTranslation("conversations");
  const help = useId();
  const [text, setText] = useState("");
  const [sending, setSending] = useState(false);
  const [sent, setSent] = useState(false);
  const [error, setError] = useState("");
  const disabled = busy || sending;
  const answer = text.trim();
  const valid = !!answer && !answer.includes("\0");

  async function feedback(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (disabled || !canFeedback || !valid) return;
    setSending(true);
    setSent(false);
    setError("");
    try {
      await api(endpoint + "/feedback", {
        method: "POST",
        signal: sessionGeneration(),
        body: JSON.stringify({ text: answer }),
      });
      setText("");
      setSent(true);
    } catch (cause) {
      setError(errorText(cause));
    } finally {
      setSending(false);
    }
  }

  return (
    <div className="space-y-2 [&_button]:h-auto [&_button]:min-h-11 [&_button]:max-w-full [&_button]:whitespace-normal [&_button]:[overflow-wrap:anywhere]">
      <div className="flex flex-wrap gap-2">
        <Button type="button" disabled={disabled || !canCreate} onClick={() => onDecision(true)}>{t("actionCardCreateGroup")}</Button>
        <Button type="button" variant="outline" disabled={disabled} onClick={() => onDecision(false)}>{t("actionCardReject")}</Button>
      </div>
      {canFeedback && (
        <AutoForm className="space-y-2" onSubmit={feedback}>
          <textarea rows={1} value={text} maxLength={4096} disabled={disabled}
            aria-label={t("decisionInstruction")} aria-describedby={help} placeholder={t("decisionInstruction")}
            className="block max-h-40 min-h-11 w-full resize-none rounded-lg border bg-background px-3 py-2.5 text-base [field-sizing:content] placeholder:text-muted-foreground focus-visible:outline-2 focus-visible:outline-ring sm:text-sm"
            onChange={event => { setText(event.target.value); setSent(false); }} />
          <p id={help} className="text-muted-foreground">{t("actionCardFeedbackHelp")}</p>
          <Button type="submit" variant="outline" disabled={disabled || !valid} aria-busy={sending}>{t("actionCardSendFeedback")}</Button>
          {error && <InlineAlert>{error}</InlineAlert>}
          {sent && <p role="status">{t("actionCardFeedbackAccepted")}</p>}
        </AutoForm>
      )}
    </div>
  );
}
