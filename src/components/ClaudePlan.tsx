// Claude subscription usage: the 5-hour and weekly limits, as
// Claude Code last reported them through See Bar's plugin.
import { listen } from "@tauri-apps/api/event";
import { useEffect, useState } from "react";
import { useClock } from "../lib/clock";
import { ago } from "../lib/format";
import { errorText, ipc, type ClaudePlanState, type PlanReading, type PlanWindow } from "../lib/ipc";
import { ProviderMark } from "./ProviderMark";

export const LINK_CHANGED = "claude-plan-link";

function useClaudePlan() {
  const [plan, setPlan] = useState<ClaudePlanState | null>(null);
  useClock();
  useEffect(() => {
    const load = () => ipc.claudePlan().then(setPlan).catch(() => {});
    load();
    const un = listen<PlanReading>("claude-plan", (e) => setPlan((p) => (p ? { ...p, reading: e.payload } : p)));
    const unSeen = listen<string>("claude-plan-seen", (e) => setPlan((p) => (p ? { ...p, seenAt: e.payload } : p)));
    // Connect/Disconnect: every card reloads.
    window.addEventListener(LINK_CHANGED, load);
    return () => {
      un.then((f) => f());
      unSeen.then((f) => f());
      window.removeEventListener(LINK_CHANGED, load);
    };
  }, []);
  return [plan, setPlan] as const;
}

function when(iso: string): string {
  const d = new Date(iso);
  const sameDay = d.toDateString() === new Date().toDateString();
  if (sameDay) return d.toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" });
  // A weekday alone would be ambiguous a week or more out (monthly limits).
  if (d.getTime() - Date.now() > 6 * 86400_000) return d.toLocaleDateString(undefined, { month: "short", day: "numeric" });
  return d.toLocaleDateString(undefined, { weekday: "short", hour: "numeric", minute: "2-digit" });
}

/** Redraws once when `iso` arrives: the panel's clock may be stopped then. */
function useRedrawAt(iso: string | null) {
  const [, redraw] = useState(0);
  useEffect(() => {
    const ms = iso === null ? NaN : new Date(iso).getTime() - Date.now();
    if (!(ms > 0 && ms < 2 ** 31 - 1000)) return;
    const t = window.setTimeout(() => redraw((n) => n + 1), ms + 500);
    return () => window.clearTimeout(t);
  }, [iso]);
}

export function Window({ label, w }: { label: string; w: PlanWindow | null }) {
  useRedrawAt(w?.resetsAt ?? null);
  if (!w) {
    return (
      <div className="plan-win">
        <span className="fig-k">{label}</span>
        <span className="fig-v">—</span>
      </div>
    );
  }
  const passed = w.resetsAt !== null && new Date(w.resetsAt).getTime() <= Date.now();
  const pct = Math.round(w.usedPct);
  const tone = passed ? "" : pct >= 90 ? "hot" : pct >= 70 ? "warm" : "";
  return (
    <div className={`plan-win ${tone}`} title={passed ? "This window has reset since the last reading" : undefined}>
      <span className="fig-k">{label}</span>
      <span className="fig-v">{passed ? "reset" : `${pct}%`}</span>
      <span className="plan-bar" aria-hidden="true">
        <span style={{ width: `${passed ? 0 : Math.min(100, w.usedPct)}%` }} />
      </span>
      {w.resetsAt && <span className="sub small">{passed ? `at ${when(w.resetsAt)}` : `resets ${when(w.resetsAt)}`}</span>}
    </div>
  );
}

/** Runs a connect/disconnect call and tells every card to reload. */
function useLinkAction(setPlan: (p: ClaudePlanState) => void) {
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  async function run(f: () => Promise<ClaudePlanState>): Promise<boolean> {
    setBusy(true);
    setErr(null);
    try {
      setPlan(await f());
      window.dispatchEvent(new Event(LINK_CHANGED));
      return true;
    } catch (e) {
      setErr(errorText(e));
      return false;
    } finally {
      setBusy(false);
    }
  }
  return { busy, err, run };
}

/** "Usage ↗" (just the arrow beside figures): claude.ai's own usage page, in its own window, on click only. */
function UsageButton({ compact, onError }: { compact: boolean; onError: (e: string) => void }) {
  return (
    <button
      className={`btn ghost small usage-btn${compact ? " compact" : ""}`}
      title="Open your usage page on claude.ai"
      aria-label="Open your usage page on claude.ai"
      onClick={() => ipc.openClaudeUsage().catch((e) => onError(errorText(e)))}
    >
      {compact ? "↗" : "Usage ↗"}
    </button>
  );
}

/** The row at the top of the list, once added from Add key (or while
 *  Claude Code reports figures). Click it for details. */
export function ClaudePlanCard() {
  const [plan, setPlan] = useClaudePlan();
  const [open, setOpen] = useState(false);
  const { busy, err, run } = useLinkAction(setPlan);
  const [usageErr, setUsageErr] = useState<string | null>(null);
  if (!plan || (!plan.shown && !plan.connected && !plan.reading)) return null;
  const r = plan.reading;
  return (
    <section className={`row plan-card${open ? " open" : ""}`} aria-label="Claude plan usage">
      <div className="row-line">
        <button className="row-main plan-main" aria-expanded={open} onClick={() => setOpen(!open)}>
          <ProviderMark id="claude" name="Claude" />
          <span className="row-text">
            <span className="row-top">
              <strong>Claude plan</strong>
            </span>
            <span className="sub small">
              {r
                ? `Claude Code · ${ago(r.at)}${r.model ? ` · ${r.model}` : ""}`
                : !plan.connected
                  ? "Session and weekly limits on claude.ai"
                  : plan.seenAt
                    ? `Claude Code · ${ago(plan.seenAt)} · no plan figures yet`
                    : "Shows after a reply in a new Claude Code session"}
            </span>
          </span>
          {r && (
            <span className="figures">
              <Window label="session" w={r.fiveHour} />
              <Window label="week" w={r.sevenDay} />
            </span>
          )}
        </button>
        <UsageButton compact={!!r} onError={setUsageErr} />
      </div>
      {usageErr && <p className="error pad" role="alert">{usageErr}</p>}
      {open && (
        <div className="detail">
          <p className="hint">
            {plan.connected
              ? "Claude Code is connected: your limits update here after each reply, in the desktop app or a terminal. Use on claude.ai counts too, and shows at the next Claude Code reply."
              : "Connect Claude Code and your limits show on this row after each reply, in the desktop app or a terminal. This adds a small See Bar plugin to Claude Code; it applies to new sessions."}
          </p>
          <p className="hint">
            Usage opens Claude's own usage page in a window beside the panel. See Bar never reads that page.
          </p>
          <div className="actions">
            {plan.connected ? (
              <button className="btn ghost" disabled={busy} onClick={() => run(ipc.claudePlanDisconnect)}>
                Disconnect Claude Code
              </button>
            ) : (
              <button className="btn primary" disabled={busy} onClick={() => run(ipc.claudePlanConnect)}>
                Connect Claude Code
              </button>
            )}
            <button className="btn ghost danger-text" disabled={busy} onClick={() => run(() => ipc.claudePlanShow(false))}>
              Remove from panel
            </button>
          </div>
          {err && <p className="error" role="alert">{err}</p>}
        </div>
      )}
    </section>
  );
}

/** Add key → Claude plan: no key; adds the row and connects Claude Code. */
export function ClaudePlanConnect({ onDone }: { onDone: () => void }) {
  const [plan, setPlan] = useClaudePlan();
  const { busy, err, run } = useLinkAction(setPlan);
  const onPanel = !!plan && (plan.shown || plan.connected || !!plan.reading);
  return (
    <div className="so-body form">
      <div className="chosen">
        <ProviderMark id="claude" name="Claude" />
        <div>
          <div className="provider">Claude plan (Pro / Max)</div>
          <div className="hint">Your subscription's limits — no key needed</div>
        </div>
      </div>
      <p className="hint">
        Adds a Claude plan row above your keys with your session (5-hour) and weekly limits. Claude Code reports them
        after each reply, in the desktop app or a terminal, through a small See Bar plugin this adds to it. It
        applies to new Claude Code sessions.
      </p>
      {onPanel ? (
        <p className="hint ok-text">Already on your panel — the Claude plan row is at the top of the list.</p>
      ) : (
        <div className="actions">
          <button
            className="btn primary"
            disabled={busy || !plan}
            onClick={async () => {
              if (await run(() => ipc.claudePlanShow(true))) onDone();
            }}
          >
            {busy ? "Adding…" : "Add to panel"}
          </button>
        </div>
      )}
      {err && <p className="error" role="alert">{err}</p>}
    </div>
  );
}
