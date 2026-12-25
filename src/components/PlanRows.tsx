// Rows that need no key: what Antigravity, Codex, Copilot and OpenCode say
// through their own programs on this PC. One card and one "Add key" page serve all.
import { listen } from "@tauri-apps/api/event";
import { useEffect, useState } from "react";
import { ago, money } from "../lib/format";
import { errorText, ipc, type Limit, type LimitGroup, type PlanRowState, type PlanTool, type Spend } from "../lib/ipc";
import { useClock } from "../lib/clock";
import { LINK_CHANGED, Window } from "./ClaudePlan";
import { ProviderMark } from "./ProviderMark";
import { PC, isMac, isWindows } from "../lib/platform";

interface About {
  id: PlanTool;
  /** On the row. */
  name: string;
  /** In the Add key list. */
  title: string;
  listHint: string;
  search: string;
  addHint: string;
  addText: string;
  missing: string;
  details: string;
}

/** In the order the rows show. */
export const PLAN_TOOLS: About[] = [
  {
    id: "antigravity",
    name: "Antigravity",
    title: "Antigravity plan",
    listHint: "Subscription limits via the Antigravity CLI — no key",
    search: "antigravity plan google ai pro ultra gemini subscription",
    addHint: "Your Google AI plan's limits — no key needed",
    addText:
      `Adds an Antigravity row above your keys with your session (5-hour) and weekly limits, for Gemini and for Claude and GPT models. See Bar asks the Antigravity CLI (agy) on this ${PC}, which uses no quota. It never sees your Google sign-in.`,
    missing: `The Antigravity CLI isn't on this ${PC}. Install it from antigravity.google, run agy once to sign in, then come back.`,
    details: "See Bar asks the Antigravity CLI for your limits. That uses no quota, and covers what you do in the Antigravity app too.",
  },
  {
    id: "codex",
    name: "Codex",
    title: "Codex (ChatGPT plan)",
    listHint: "Subscription limits via Codex — no key",
    search: "codex chatgpt plan plus pro openai subscription",
    addHint: "Your ChatGPT plan's Codex limits — no key needed",
    addText:
      `Adds a Codex row above your keys with the limits your ChatGPT plan has, such as 5-hour and weekly. See Bar asks Codex on this ${PC}, which uses no quota. It never sees your ChatGPT sign-in.`,
    missing: `Codex isn't on this ${PC}. Install the Codex app or CLI from OpenAI, sign in with ChatGPT, then come back.`,
    details: "See Bar asks Codex for your limits. That uses no quota, and covers Codex everywhere you use this ChatGPT account.",
  },
  {
    id: "copilot",
    name: "GitHub Copilot",
    title: "GitHub Copilot",
    listHint: "Monthly allowance via the Copilot CLI — no key",
    search: "github copilot plan pro premium requests microsoft subscription",
    addHint: "Your monthly Copilot allowance — no key needed",
    addText:
      `Adds a Copilot row above your keys with how much of this month's allowance is used. See Bar asks the Copilot CLI on this ${PC}, which uses none of it. It never sees your GitHub sign-in.`,
    missing: `The Copilot CLI isn't on this ${PC}. Install it (${isWindows ? "winget install GitHub.Copilot" : isMac ? "brew install copilot-cli" : "npm install -g @github/copilot"}), run copilot login, then come back.`,
    details: "See Bar asks the Copilot CLI for your allowance. That uses none of it, and covers Copilot in your editor too.",
  },
  {
    id: "opencode",
    name: "OpenCode",
    title: "OpenCode spend",
    listHint: "Estimated spend per model, from OpenCode — no key",
    search: "opencode spend cost meta muse",
    addHint: "What you spend through OpenCode — no key needed",
    addText:
      `Adds an OpenCode row above your keys with your estimated spend over 7 and 30 days. The keys you use in OpenCode show their share too, which helps for services with no billing API, such as Meta. It only counts OpenCode on this ${PC}.`,
    missing: `OpenCode isn't on this ${PC}. Install it from opencode.ai, then come back.`,
    details:
      `OpenCode's own estimate from the tokens it used on this ${PC}. Your real bill can differ, and use outside OpenCode isn't counted.`,
  },
];

const CHANGED = "plan-row";

/** Every plan row loads its figures again. */
export function reloadPlanRows() {
  window.dispatchEvent(new Event(CHANGED));
  window.dispatchEvent(new Event(LINK_CHANGED));
}

/** Follows one tool's row: loads it, and reloads when a check ends or the row is added. */
export function usePlanRow(tool: PlanTool) {
  const [st, setSt] = useState<PlanRowState | null>(null);
  useClock();
  useEffect(() => {
    const load = () => ipc.planRow(tool).then(setSt).catch(() => {});
    load();
    // true when a check starts; false once its result is stored.
    const un = listen<{ tool: PlanTool; checking: boolean }>("plan-checking", (e) => {
      if (e.payload.tool !== tool) return;
      if (e.payload.checking) setSt((s) => (s ? { ...s, checking: true } : s));
      else ipc.planRow(tool).then((s) => setSt({ ...s, checking: false })).catch(() => {});
    });
    window.addEventListener(CHANGED, load);
    return () => {
      un.then((f) => f());
      window.removeEventListener(CHANGED, load);
    };
  }, [tool]);
  return st;
}

/** Adds or removes a row, and tells everything that shows it. */
async function show(tool: PlanTool, on: boolean) {
  await ipc.planRowShow(tool, on);
  window.dispatchEvent(new Event(CHANGED));
}

// ---- Limits -----------------------------------------------------------------

const labels: Record<string, string> = { "5h": "session", weekly: "week", monthly: "month" };
export const windowLabel = (w: string) => labels[w] ?? w;

/** The shortest window first, like the Claude plan row. */
function ordered(limits: Limit[]): Limit[] {
  const order = ["5h", "weekly", "monthly"];
  const rank = (l: Limit) => (order.indexOf(l.window) + order.length + 1) % (order.length + 1);
  return [...limits].sort((a, b) => rank(a) - rank(b));
}

/** Two fit beside the name: the shortest window, and the fullest of the rest. */
function mainTwo(limits: Limit[]): Limit[] {
  const [first, ...rest] = ordered(limits);
  if (rest.length < 2) return ordered(limits);
  return [first, rest.reduce((a, b) => ((b.usedPct ?? 0) > (a.usedPct ?? 0) ? b : a))];
}

export function Limits({ limits, all = false, stale = false }: { limits: Limit[]; all?: boolean; stale?: boolean }) {
  return (
    <span className={`figures limits${stale ? " stale" : ""}`}>
      {(all ? ordered(limits) : mainTwo(limits)).map((l) =>
        l.usedPct === null && l.left !== null ? (
          <span key={l.window} className="plan-win">
            <span className="fig-k">{windowLabel(l.window)}</span>
            <span className="fig-v">{l.left} left</span>
          </span>
        ) : (
          <Window
            key={l.window}
            label={windowLabel(l.window)}
            w={l.usedPct === null ? null : { usedPct: l.usedPct, resetsAt: l.resetsAt }}
          />
        ),
      )}
    </span>
  );
}

const inUse = (g: LimitGroup) => g.limits.some((l) => (l.usedPct ?? 0) > 0 || l.left !== null);
const shortName = (g: LimitGroup) => g.name.replace(/\s+models$/i, "");

// ---- Spend ------------------------------------------------------------------

export function totals(spend: Spend[]) {
  return spend.reduce((t, s) => ({ days7: t.days7 + s.days7, days30: t.days30 + s.days30 }), { days7: 0, days30: 0 });
}

export function SpendFigures({ days7, days30, title }: { days7: number; days30: number; title: string }) {
  return (
    <span className="figures" title={title}>
      <span className="fig">
        <span className="fig-k">30 days<span className="prov derived">≈</span></span>
        <span className="fig-v">{money(days30)}</span>
      </span>
      <span className="fig">
        <span className="fig-k">7 days<span className="prov derived">≈</span></span>
        <span className="fig-v">{money(days7)}</span>
      </span>
    </span>
  );
}

function SpendTable({ spend }: { spend: Spend[] }) {
  if (spend.length === 0) return <p className="hint">Nothing that costs money in the last 30 days.</p>;
  return (
    <table className="spend">
      <thead>
        <tr><th>Model</th><th>30 days</th><th>7 days</th></tr>
      </thead>
      <tbody>
        {spend.map((s) => (
          <tr key={`${s.provider}/${s.model}`}>
            <td><span className="sub">{s.provider}/</span>{s.model}</td>
            <td>{money(s.days30)}</td>
            <td>{money(s.days7)}</td>
          </tr>
        ))}
      </tbody>
    </table>
  );
}

// ---- The row ----------------------------------------------------------------

export function PlanRows() {
  return <>{PLAN_TOOLS.map((t) => <PlanCard key={t.id} about={t} />)}</>;
}

function PlanCard({ about }: { about: About }) {
  const st = usePlanRow(about.id);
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
  // "Codex · Codex · just now" says it twice.
  const lead = first && shortName(first) !== about.name ? `${shortName(first)} · ` : "";
  const run = (p: Promise<unknown>) => {
    setErr(null);
    p.catch((e) => setErr(errorText(e)));
  };

  return (
    <section className={`row plan-card tool-row${open ? " open" : ""}`} aria-label={`${about.name} usage`}>
      <button className="row-main plan-main" aria-expanded={open} onClick={() => setOpen(!open)}>
        <ProviderMark id={about.id} name={about.name} />
        <span className="row-text">
          <span className="row-top">
            <strong>{about.name}</strong>
          </span>
          <span className={`sub small${st.error && !st.checking ? " warn-text" : ""}`}>
            {lead}
            {status}
          </span>
        </span>
        {first && <Limits limits={first.limits} />}
        {st.spend && <SpendFigures {...totals(st.spend)} title={`OpenCode's own estimate, on this ${PC}`} />}
      </button>
      {used.map((g) => (
        <div key={g.name} className="plan-extra">
          <span className="sub small">{shortName(g)}</span>
          <Limits limits={g.limits} />
        </div>
      ))}
      {open && (
        <div className="detail">
          {st.error && <p className="error" role="alert">{st.error}</p>}
          {first && first.limits.length > 2 && <Limits limits={first.limits} all />}
          {st.spend && <SpendTable spend={st.spend} />}
          {st.note && <p className="hint">{st.note}</p>}
          {idle.length > 0 && <p className="hint">Unused right now: {idle.map(shortName).join(", ")}.</p>}
          <p className="hint">{about.details} “Refresh usage every” in Settings sets how often.</p>
          <div className="actions">
            <button className="btn ghost" disabled={st.checking} onClick={() => run(ipc.planRowCheck(about.id))}>
              {st.checking ? "Checking…" : "Check now"}
            </button>
            <button className="btn ghost danger-text" onClick={() => run(show(about.id, false))}>
              Remove from panel
            </button>
          </div>
          {err && <p className="error" role="alert">{err}</p>}
        </div>
      )}
    </section>
  );
}

/** Add key → a tool: no key; adds the row and checks at once. */
export function PlanConnect({ tool, onDone }: { tool: PlanTool; onDone: () => void }) {
  const about = PLAN_TOOLS.find((t) => t.id === tool)!;
  const st = usePlanRow(tool);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  async function add() {
    setBusy(true);
    setErr(null);
    try {
      await show(tool, true);
      onDone();
    } catch (e) {
      setErr(errorText(e));
      setBusy(false);
    }
  }
  return (
    <div className="so-body form">
      <div className="chosen">
        <ProviderMark id={tool} name={about.name} />
        <div>
          <div className="provider">{about.title}</div>
          <div className="hint">{about.addHint}</div>
        </div>
      </div>
      <p className="hint">{about.addText}</p>
      {st?.shown ? (
        <p className="hint ok-text">Already on your panel — the {about.name} row is above your keys.</p>
      ) : (
        <>
          {st && !st.installed && <p className="error" role="alert">{about.missing}</p>}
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
