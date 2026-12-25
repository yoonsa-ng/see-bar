// Detail-view pieces: 30-day sparkline, manual balance entry,
// low-balance threshold, and the OpenAI/Anthropic admin key + budget.
import { useEffect, useState } from "react";
import { errorText, ipc, type KeyRow, type Point } from "../lib/ipc";
import { adminKeyName, money, parseAmount, usesAdminKey } from "../lib/format";
import { isWindows } from "../lib/platform";

/** Hand-rolled SVG sparkline of the last 30 days. */
export function Sparkline({ row }: { row: KeyRow }) {
  const [points, setPoints] = useState<Point[] | null>(null);
  const asOf = row.usage?.asOf;
  useEffect(() => {
    let live = true;
    ipc.keyHistory(row.id).then((p) => live && setPoints(p)).catch(() => live && setPoints([]));
    return () => {
      live = false;
    };
  }, [row.id, asOf]);

  if (!points) return null;
  if (points.length < 2) {
    return <p className="hint spark-empty">The 30-day chart fills in as daily figures arrive.</p>;
  }
  const W = 300;
  const H = 44;
  const pad = 3;
  const vals = points.map((p) => p.value);
  const lo = Math.min(...vals);
  const hi = Math.max(...vals);
  const span = hi - lo || 1;
  // x by calendar day across the 30-day window, so gaps read as gaps.
  const t0 = Date.parse(points[0].day);
  const t1 = Date.parse(points[points.length - 1].day);
  const tSpan = t1 - t0 || 1;
  const xy = points.map((p) => {
    const x = pad + ((Date.parse(p.day) - t0) / tSpan) * (W - 2 * pad);
    const y = H - pad - ((p.value - lo) / span) * (H - 2 * pad);
    return [x, y] as const;
  });
  const line = xy.map(([x, y], i) => `${i ? "L" : "M"}${x.toFixed(1)},${y.toFixed(1)}`).join(" ");
  const area = `${line} L${xy[xy.length - 1][0].toFixed(1)},${H} L${xy[0][0].toFixed(1)},${H} Z`;
  const budget = row.usage?.leftKind === "budget";
  const c = row.usage?.currency ?? "USD";
  const [lx, ly] = xy[xy.length - 1];
  return (
    <figure className="spark">
      <svg viewBox={`0 0 ${W} ${H}`} preserveAspectRatio="none" role="img"
        aria-label={`${budget ? "Month-to-date spend" : "Balance"} over ${points.length} days, from ${money(points[0].value, c)} to ${money(points[points.length - 1].value, c)}`}>
        <path d={area} className="spark-area" />
        <path d={line} className="spark-line" vectorEffect="non-scaling-stroke" />
        <circle cx={lx} cy={ly} r="2.5" className="spark-dot" />
      </svg>
      <figcaption className="hint">
        {budget ? "Spend this month" : "Balance"}, last 30 days · {money(lo, c)}–{money(hi, c)}
      </figcaption>
    </figure>
  );
}

/** A small inline "amount + Save" form. */
function AmountForm({
  initial,
  placeholder,
  saveLabel,
  allowClear,
  onSave,
  children,
}: {
  initial: number | null;
  placeholder: string;
  saveLabel: string;
  allowClear: boolean;
  onSave: (v: number | null) => Promise<void>;
  children?: React.ReactNode;
}) {
  const [v, setV] = useState(initial === null ? "" : String(initial));
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  async function submit(e: React.FormEvent) {
    e.preventDefault();
    const n = parseAmount(v);
    if (n === "bad") return setErr("Enter a number, zero or more.");
    if (n === null && !allowClear) return setErr("Enter an amount.");
    setBusy(true);
    setErr(null);
    try {
      await onSave(n);
    } catch (x) {
      setErr(errorText(x));
    } finally {
      setBusy(false);
    }
  }
  return (
    <form className="inline-edit" onSubmit={submit}>
      <input inputMode="decimal" value={v} onChange={(e) => setV(e.target.value)} placeholder={placeholder} disabled={busy} />
      {children}
      <button type="submit" className="btn small" disabled={busy}>{saveLabel}</button>
      {err && <span className="error inline-err" role="alert">{err}</span>}
    </form>
  );
}

/** Manual balance for keys without a live adapter. */
export function ManualBalance({ row, onChanged }: { row: KeyRow; onChanged: (r: KeyRow) => void }) {
  const [currency, setCurrency] = useState(row.usage?.currency ?? (row.providerId === "deepseek" ? "CNY" : "USD"));
  return (
    <>
      <dt>Balance</dt>
      <dd>
        <AmountForm
          key={row.usage?.asOf ?? "none"}
          initial={null}
          placeholder={row.usage?.left != null ? `now ${money(row.usage.left, row.usage.currency)}` : "e.g. 25.00"}
          saveLabel="Record"
          allowClear={false}
          onSave={async (n) => onChanged(await ipc.addManualBalance(row.id, n!, currency))}
        >
          <select value={currency} onChange={(e) => setCurrency(e.target.value)} aria-label="Currency">
            {["USD", "EUR", "CNY", "GBP", "JPY", "KRW"].map((c) => (
              <option key={c}>{c}</option>
            ))}
          </select>
        </AmountForm>
        <span className="sub block">Each entry is kept; weekly use is the drop between entries, top-ups excluded.</span>
      </dd>
    </>
  );
}

/** Low-balance alert: amber row, tray badge, one toast per crossing. */
export function AlertThreshold({ row, onChanged }: { row: KeyRow; onChanged: (r: KeyRow) => void }) {
  const c = row.usage?.currency ?? "USD";
  const budget = row.usage?.leftKind === "budget";
  return (
    <>
      <dt>Alert below</dt>
      <dd>
        <AmountForm
          initial={row.lowBalanceThreshold}
          placeholder={`${c} — empty for no alert`}
          saveLabel="Set"
          allowClear
          onSave={async (n) => onChanged(await ipc.setThreshold(row.id, n))}
        />
        <span className="sub block">
          {row.lowBalanceThreshold === null
            ? `No alert. Set an amount of ${budget ? "budget left" : "balance"} to get one toast when it drops below.`
            : `Toast once when ${budget ? "budget left" : "the balance"} drops below ${money(row.lowBalanceThreshold, c)}.`}
        </span>
      </dd>
    </>
  );
}

/** OpenAI/Anthropic/xAI: the separately vaulted admin key. */
export function AdminKey({ row, onChanged }: { row: KeyRow; onChanged: (r: KeyRow) => void }) {
  const name = adminKeyName(row.providerId);
  const Name = name[0].toUpperCase() + name.slice(1);
  const [adding, setAdding] = useState(false);
  const [secret, setSecret] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [checkErr, setCheckErr] = useState<string | null>(null);
  const [confirmDrop, setConfirmDrop] = useState(false);

  async function save(skipCheck: boolean) {
    setBusy(true);
    setErr(null);
    setCheckErr(null);
    try {
      const out = await ipc.setAdminKey(row.id, secret, skipCheck);
      if (out.row) {
        setSecret("");
        setAdding(false);
        onChanged(out.row);
        if (out.note) setErr(out.note);
      } else setCheckErr(out.checkError);
    } catch (x) {
      setErr(errorText(x));
    } finally {
      setBusy(false);
    }
  }

  async function drop() {
    setBusy(true);
    setErr(null);
    try {
      onChanged(await ipc.removeAdminKey(row.id));
      setConfirmDrop(false);
    } catch (x) {
      setErr(errorText(x));
    } finally {
      setBusy(false);
    }
  }

  return (
    <>
      <dt>{Name}</dt>
      <dd>
        {row.adminLast4 && !adding ? (
          confirmDrop ? (
            <span className="revealed">
              <span className="sub">Remove it? Usage figures for this row go too.</span>
              <button className="link small-link danger-text" onClick={drop} disabled={busy}>Remove</button>
              <button className="link small-link" onClick={() => setConfirmDrop(false)} disabled={busy}>Keep</button>
            </span>
          ) : (
            <>
              <span className="revealed">
                <span className="mono">•••• {row.adminLast4}</span>
                <button className="link small-link" onClick={() => setAdding(true)}>Replace</button>
                <button className="link small-link" onClick={() => setConfirmDrop(true)}>Remove</button>
              </span>
              {isWindows && <HelloSwitch row={row} admin onChanged={onChanged} />}
            </>
          )
        ) : !adding ? (
          <span className="revealed">
            <span className="sub">None — no live figures.</span>
            <button className="link small-link" onClick={() => setAdding(true)}>Add {name}…</button>
          </span>
        ) : (
          <div className="admin-add">
            <p className="scope-warn">
              A {name} can manage your whole {row.providerName} {row.providerId === "xai" ? "team" : "organization"}. See
              Bar only reads billing with it, {isWindows && "keeps it behind Windows Hello, "}and never shows or copies it. Figures
              cover the whole {row.providerId === "xai" ? "team" : "organization"}.
            </p>
            <form
              className="inline-edit"
              onSubmit={(e) => {
                e.preventDefault();
                save(false);
              }}
            >
              <input type="password" value={secret} onChange={(e) => setSecret(e.target.value)} placeholder={`Paste ${name}`}
                spellCheck={false} autoComplete="off" disabled={busy} />
              <button type="submit" className="btn small" disabled={busy || !secret}>{busy ? "Checking…" : "Check and save"}</button>
              <button type="button" className="btn ghost small" onClick={() => { setAdding(false); setSecret(""); setErr(null); setCheckErr(null); }} disabled={busy}>
                Cancel
              </button>
            </form>
            {checkErr && (
              <p className="error" role="alert">
                Check failed: {checkErr}{" "}
                <button className="link small-link" onClick={() => save(true)} disabled={busy}>Save without checking</button>
              </p>
            )}
          </div>
        )}
        {/* Outside the form: a key can be saved with a warning, which closes it. */}
        {err && <p className="error" role="alert">{err}</p>}
      </dd>
    </>
  );
}

/** Postpaid services: the monthly budget "left" is counted from. */
export function Budget({ row, onChanged }: { row: KeyRow; onChanged: (r: KeyRow) => void }) {
  return (
    <>
      <dt>Budget</dt>
      <dd>
        <AmountForm
          initial={row.budget}
          placeholder={`${row.usage?.currency ?? "USD"} per month — empty for none`}
          saveLabel="Set"
          allowClear
          onSave={async (n) => onChanged(await ipc.setBudget(row.id, n))}
        />
        <span className="sub block">"Left" is this budget minus the {row.providerId === "cloudflare" ? "account" : "organization"}'s spend this month (UTC).</span>
      </dd>
    </>
  );
}

/** Another API's website, where its logo comes from. */
export function Website({ row, onChanged }: { row: KeyRow; onChanged: (r: KeyRow) => void }) {
  const [editing, setEditing] = useState(false);
  const [v, setV] = useState(row.customBaseUrl ?? "");
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState<string | null>(null);

  async function save(e: React.FormEvent) {
    e.preventDefault();
    setBusy(true);
    setMsg(null);
    try {
      const next = await ipc.setWebsite(row.id, v.trim() || null);
      onChanged(next);
      setV(next.customBaseUrl ?? "");
      setEditing(false);
      if (next.customBaseUrl && !next.logo) setMsg("No logo found there, so the initials stay.");
    } catch (x) {
      setMsg(errorText(x));
    } finally {
      setBusy(false);
    }
  }

  return (
    <>
      <dt>Website</dt>
      <dd>
        {editing ? (
          <form className="inline-edit" onSubmit={save}>
            <input value={v} onChange={(e) => setV(e.target.value)} placeholder="e.g. stripe.com" spellCheck={false} disabled={busy} autoFocus
              onKeyDown={(e) => e.key === "Escape" && setEditing(false)} />
            <button type="submit" className="btn small" disabled={busy}>{busy ? "Getting logo…" : "Save"}</button>
          </form>
        ) : (
          <button className="link wrap" onClick={() => setEditing(true)}>
            {row.customBaseUrl ? `${row.customBaseUrl} — edit` : "Add one to get its logo"}
          </button>
        )}
        {msg && <span className="sub block" role="status">{msg}</span>}
      </dd>
    </>
  );
}

/** Windows Hello protection for one stored key. Turning it on or off
 *  asks for a gesture; the first time, Windows also sets up the Hello key. */
export function HelloSwitch({ row, admin = false, onChanged }: { row: KeyRow; admin?: boolean; onChanged: (r: KeyRow) => void }) {
  const on = admin ? !!row.adminBound : row.bound;
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  // The key used for refresh: the admin key for OpenAI/Anthropic, else the row's own.
  const drivesRefresh = admin || !usesAdminKey(row.providerId);
  async function toggle() {
    setBusy(true);
    setErr(null);
    try {
      onChanged(await ipc.setKeyBound(row.id, admin, !on));
    } catch (x) {
      setErr(errorText(x));
    } finally {
      setBusy(false);
    }
  }
  return (
    <span className="hello-switch">
      <label className="check">
        <input type="checkbox" checked={on} onChange={toggle} disabled={busy} />
        <span>{busy ? "Waiting for Windows Hello…" : "Require Windows Hello"}</span>
      </label>
      <span className="sub block">
        {on
          ? `Only a Hello gesture can decrypt ${admin ? `the ${adminKeyName(row.providerId)}` : "this key"}${drivesRefresh && row.tracked ? "; figures update while unlocked" : ""}.`
          : `Encrypted with Windows (DPAPI)${drivesRefresh && row.tracked ? "; refreshes while locked" : ""}.`}
      </span>
      {err && <span className="error inline-err" role="alert">{err}</span>}
    </span>
  );
}
