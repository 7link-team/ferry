import { commonText } from "../i18n/i18n";

export const SERVICE_RECOVERED = "ferry:service-recovered";
const observers = new Set<() => void>();
let recovering = false;

export const isRecovering = () => recovering;

export function subscribeRecovery(observer: () => void) {
  observers.add(observer);
  return () => { observers.delete(observer); };
}

export function startRecovery() {
  if (recovering) return;
  recovering = true;
  observers.forEach(observer => observer());
}

export function finishRecovery() {
  if (!recovering) return;
  recovering = false;
  observers.forEach(observer => observer());
  window.dispatchEvent(new Event(SERVICE_RECOVERED));
}

export function observeRecoveryResponse(status: number, header: string | null | undefined) {
  if (status !== 503 || header !== "service_recovering") return false;
  startRecovery();
  return true;
}

export function mayWrite(method?: string) {
  return !["GET", "HEAD", "OPTIONS"].includes((method ?? "GET").toUpperCase());
}

export function recoveryText(method?: string) {
  return commonText(mayWrite(method) ? "app.saveUnconfirmed" : "app.reconnecting");
}
