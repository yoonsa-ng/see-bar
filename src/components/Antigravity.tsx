// Antigravity plan usage: what the official Antigravity CLI says is
// left of the account's limits, for the desktop app and the CLI alike.
import { listen } from "@tauri-apps/api/event";
import { useEffect, useState } from "react";
import { ago } from "../lib/format";
import { errorText, ipc, type AntigravityGroup, type AntigravityLimit, type AntigravityState } from "../lib/ipc";
import { Window } from "./ClaudePlan";
import { ProviderMark } from "./ProviderMark";

const CHANGED = "antigravity-row";

function useAntigravity() {
  const [st, setSt] = useState<AntigravityState | null>(null);
  const [, tick] = useState(0);
  useEffect(() => {
    const load = () => ipc.antigravity().then(setSt).catch(() => {});
    load();
    // true when a check starts; false once its result is stored.
    const un = listen<boolean>("antigravity-checking", (e) =>
      e.payload
        ? setSt((s) => (s ? { ...s, checking: true } : s))
        : ipc.antigravity().then((s) => setSt({ ...s, checking: false })).catch(() => {}),
    );
    window.addEventListener(CHANGED, load);
    const t = window.setInterval(() => tick((n) => n + 1), 30_000);
    return () => {
      un.then((f) => f());
      window.removeEventListener(CHANGED, load);
      window.clearInterval(t);
    };
  }, []);
  return [st, setSt] as const;
}

const shortName = (g: AntigravityGroup) => g.name.replace(/\s+models$/i, "");
const labels: Record<string, string> = { "5h": "session", weekly: "week" };
const inUse = (g: AntigravityGroup) => g.limits.some((l) => (l.usedPct ?? 0) > 0 || l.left !== null);

/** The shorter window first, like the Claude plan row. */
function ordered(g: AntigravityGroup): AntigravityLimit[] {
  const rank = (l: AntigravityLimit) => (l.window === "5h" ? 0 : l.window === "weekly" ? 1 : 2);
  return [...g.limits].sort((a, b) => rank(a) - rank(b));
}

function Limits({ g }: { g: AntigravityGroup }) {
  return (
    <span className="figures">
      {ordered(g).map((l) => {
        const label = labels[l.window] ?? l.window;
        return l.usedPct === null && l.left !== null ? (
          <span key={l.window} className="plan-win">
            <span className="fig-k">{label}</span>
            <span className="fig-v">{l.left} left</span>
          </span>
        ) : (
          <Window key={l.window} label={label} w={l.usedPct === null ? null : { usedPct: l.usedPct, resetsAt: l.resetsAt }} />
        );
      })}
    </span>
  );
}

/** The row under the Claude plan, once added from Add key. */
export function AntigravityCard() {
  const [st, setSt] = useAntigravity();
  const [open, setOpen] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  if (!st?.shown) return null;

  const [first, ...others] = st.groups;
  const used = others.filter(inUse);
  const idle = others.filter((g) => !inUse(g));
  const status = st.checking
    ? "checking…"
    : st.at
      ? ago(st.at) + (st.error ? " · last check failed" : "")
      : st.error ? "couldn't read usage" : "not checked yet";

  return (
    <section className={`row plan-card antigravity${open ? " open" : ""}`} aria-label="Antigravity usage">
      <button className="row-main plan-main" aria-expanded={open} onClick={() => setOpen(!open)}>
        <ProviderMark id="antigravity" name="Antigravity" />
        <span className="row-text">
          <span className="row-top">
            <strong>Antigravity</strong>
          </span>
          <span className={`sub small${st.error && !st.checking ? " warn-text" : ""}`}>
            {first ? `${shortName(first)} · ` : ""}
            {status}
          </span>
        </span>
        {first && <Limits g={first} />}
      </button>
      {used.map((g) => (
        <div key={g.name} className="plan-extra">
          <span className="sub small">{shortName(g)}</span>
          <Limits g={g} />
        </div>
      ))}
      {open && (
        <div className="detail">
          {st.error && <p className="error" role="alert">{st.error}</p>}
          {idle.length > 0 && <p className="hint">Unused right now: {idle.map(shortName).join(", ")}.</p>}
          <p className="hint">
            See Bar asks the Antigravity CLI for your limits when the panel refreshes. That uses no quota, and covers
            what you do in the Antigravity app too. “Refresh usage every” in Settings sets how often.
          </p>
          <div className="actions">
            <button
              className="btn ghost"
              disabled={st.checking}
              onClick={() => ipc.antigravityCheck().catch((e) => setErr(errorText(e)))}
            >
              {st.checking ? "Checking…" : "Check now"}
            </button>
            <button
              className="btn ghost danger-text"
              onClick={() => ipc.antigravityShow(false).then(setSt).catch((e) => setErr(errorText(e)))}
            >
              Remove from panel
            </button>
          </div>
          {err && <p className="error" role="alert">{err}</p>}
        </div>
      )}
    </section>
  );
}

/** Add key → Antigravity: no key; adds the row and checks at once. */
export function AntigravityConnect({ onDone }: { onDone: () => void }) {
  const [st] = useAntigravity();
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  async function add() {
    setBusy(true);
    setErr(null);
    try {
      await ipc.antigravityShow(true);
      window.dispatchEvent(new Event(CHANGED));
      onDone();
    } catch (e) {
      setErr(errorText(e));
      setBusy(false);
    }
  }
  return (
    <div className="so-body form">
      <div className="chosen">
        <ProviderMark id="antigravity" name="Antigravity" />
        <div>
          <div className="provider">Antigravity plan</div>
          <div className="hint">Your Google AI plan's limits — no key needed</div>
        </div>
      </div>
      <p className="hint">
        Adds an Antigravity row above your keys with your session (5-hour) and weekly limits, for Gemini and for Claude
        and GPT models. See Bar asks the Antigravity CLI (agy) on this PC, which uses no quota. It never sees your
        Google sign-in.
      </p>
      {st?.shown ? (
        <p className="hint ok-text">Already on your panel — the Antigravity row is above your keys.</p>
      ) : (
        <>
          {st && !st.installed && (
            <p className="error" role="alert">
              The Antigravity CLI isn't on this PC. Install it from antigravity.google, run agy once to sign in, then come
              back.
            </p>
          )}
          <div className="actions">
            <button className="btn primary" disabled={busy || !st?.installed} onClick={add}>
              {busy ? "Adding…" : "Add to panel"}
            </button>
          </div>
        </>
      )}
      {err && <p className="error" role="alert">{err}</p>}
    </div>
  );
}
