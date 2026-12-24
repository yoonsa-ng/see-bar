import { isResting } from "./clock";
export const mask = (last4: string) => `•••• ${last4}`;

/** "Added Dec 19" style date from an ISO timestamp. */
export function addedOn(iso: string): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return "";
  return d.toLocaleDateString(undefined, { month: "short", day: "numeric", year: "numeric" });
}

/** Two-letter monogram, for providers without a bundled logo. */
export function monogram(name: string): string {
  const words = name.replace(/[^\p{L}\p{N} ]/gu, " ").split(/\s+/).filter(Boolean);
  if (words.length >= 2) return (words[0][0] + words[1][0]).toUpperCase();
  return (words[0] ?? "?").slice(0, 2).toUpperCase();
}

/** What each provider class can honestly show. */
export const classNote: Record<string, string> = {
  A: "Reports usage directly",
  "A*": "Usage needs a separate admin key",
  B: "Balance only — weekly use is derived",
  P: "Reports plan limits — 5-hour, weekly",
  C: "No billing API — manual balance",
};

/** The catalog line for one provider. */
export const providerNote = (id: string, cls: string): string =>
  id === "cloudflare" ? "Any API token — spend or AI credits, if it may read them"
  : id === OTHER ? "Keep any key here, with its website's logo"
  : classNote[cls] ?? cls;

/** The catalog id for APIs See Bar doesn't know. */
export const OTHER = "custom";

/** OpenCode's name for a provider, where it differs from See Bar's. */
const OPENCODE_IDS: Record<string, string> = { together: "togetherai", fireworks: "fireworks-ai" };
export const openCodeId = (providerId: string) => OPENCODE_IDS[providerId] ?? providerId;

/** Providers that bill in credits rather than money (ElevenLabs). */
export const CREDITS = "credits";

/** "$12.34" / "¥80.00"; tiny non-zero amounts read "<$0.01". Credits read
 *  "8,450 credits", or "1.2M credits" from a million up. */
export function money(v: number | null | undefined, currency = "USD"): string {
  if (v === null || v === undefined) return "—";
  if (currency === CREDITS) {
    const n = new Intl.NumberFormat(undefined, {
      notation: Math.abs(v) >= 1_000_000 ? "compact" : "standard",
      maximumFractionDigits: Math.abs(v) >= 1_000_000 ? 1 : 0,
    }).format(v);
    return `${n} credits`;
  }
  const fmt = (n: number) => {
    // Both limits together: a minimum above the maximum throws.
    const digits = Math.abs(n) >= 1000 ? 0 : 2;
    const places = { minimumFractionDigits: digits, maximumFractionDigits: digits };
    try {
      return new Intl.NumberFormat(undefined, { style: "currency", currency, ...places }).format(n);
    } catch {
      // Not an ISO currency code, e.g. "USDT".
      return `${new Intl.NumberFormat(undefined, places).format(n)} ${currency}`.trim();
    }
  };
  if (v > 0 && v < 0.005) return `<${fmt(0.01)}`;
  return fmt(v);
}

/** An amount someone typed: "$1,234.50", "1.234,50" and "12,50" all work.
 *  null when empty, "bad" when it isn't an amount of zero or more. */
export function parseAmount(s: string): number | null | "bad" {
  let t = s.replace(/[\s\u00a0$€£¥₩]/g, "");
  if (t === "") return null;
  if (/^\d{1,3}(,\d{3})+(\.\d*)?$/.test(t)) t = t.replace(/,/g, "");
  else if (/^\d{1,3}(\.\d{3})+,\d*$/.test(t) || /^\d{1,3}(\.\d{3}){2,}$/.test(t)) t = t.replace(/\./g, "").replace(",", ".");
  else if (/^\d*,\d+$/.test(t)) t = t.replace(",", ".");
  return /^(\d+\.?\d*|\.\d+)$/.test(t) ? Number(t) : "bad";
}

/** "at 4:52 PM", or "Tue at 4:52 PM" / "Dec 9 at 4:52 PM" on another day. */
function at(d: Date, now: number): string {
  const time = d.toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
  if (d.toDateString() === new Date(now).toDateString()) return `at ${time}`;
  const recent = now - d.getTime() < 6 * 86400_000;
  return `${d.toLocaleDateString(undefined, recent ? { weekday: "short" } : { month: "short", day: "numeric" })} at ${time}`;
}

/** "just now", "4m ago", "3h ago", "2d ago"; the time of day while the panel
 *  rests and nothing would keep "4m ago" true. */
export function ago(iso: string | null | undefined, now = Date.now()): string {
  if (!iso) return "never";
  const t = new Date(iso).getTime();
  if (Number.isNaN(t)) return "";
  if (isResting()) return at(new Date(t), now);
  const s = Math.max(0, Math.round((now - t) / 1000));
  if (s < 60) return "just now";
  if (s < 3600) return `${Math.floor(s / 60)}m ago`;
  if (s < 86400) return `${Math.floor(s / 3600)}h ago`;
  return `${Math.floor(s / 86400)}d ago`;
}

/** "Mon Dec 14" from an ISO timestamp, in UTC (week windows are UTC). */
export function utcDay(iso: string): string {
  const d = new Date(iso);
  return d.toLocaleDateString(undefined, { weekday: "short", month: "short", day: "numeric", timeZone: "UTC" });
}

/** Providers whose usage is read with a separate admin/management key. */
export const ADMIN_PROVIDERS = ["openai", "anthropic", "xai"];
export const usesAdminKey = (providerId: string) => ADMIN_PROVIDERS.includes(providerId);
/** What the provider calls that key. */
export const adminKeyName = (providerId: string) => (providerId === "xai" ? "management key" : "admin key");
/** Postpaid org spend against a user budget (xAI reports a real balance). */
export const usesBudget = (providerId: string) => providerId === "openai" || providerId === "anthropic";
