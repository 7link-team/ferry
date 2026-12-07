import { dayKey, formatDate } from "../../shared/timezone";

/**
 * Work item dates are calendar labels (`YYYY-MM-DD`) in the workspace time
 * zone; UTC is only the arithmetic carrier, never a time zone conversion.
 */
const carrier = (day: string) => new Date(`${day}T00:00:00Z`);
export const addDays = (day: string, count: number) => {
  const date = carrier(day);
  date.setUTCDate(date.getUTCDate() + count);
  return date.toISOString().slice(0, 10);
};
export const daysBetween = (from: string, to: string) => Math.round((carrier(to).getTime() - carrier(from).getTime()) / 86_400_000);
export const weekday = (day: string) => (carrier(day).getUTCDay() + 6) % 7; // Monday = 0
export const today = (timezone: string | null, now = Date.now()) => dayKey(now, timezone);
export const weekRange = (day: string) => {
  const from = addDays(day, -weekday(day));
  return { from, to: addDays(from, 6) };
};
export const monthRange = (day: string) => {
  const from = `${day.slice(0, 8)}01`;
  const next = carrier(from);
  next.setUTCMonth(next.getUTCMonth() + 1);
  return { from, to: addDays(next.toISOString().slice(0, 10), -1) };
};
export const dayRange = (from: string, to: string) =>
  from && to && from <= to ? Array.from({ length: daysBetween(from, to) + 1 }, (_, i) => addDays(from, i)) : [];
/** A short, localized label for a calendar day. */
export const dayLabel = (day: string, options: Intl.DateTimeFormatOptions = { month: "short", day: "numeric" }) =>
  formatDate(carrier(day), "UTC", "date", undefined, options);
