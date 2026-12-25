import { Fragment, useEffect, useRef, useState } from "react";
import { useSecondsLeft } from "../lib/lock";
import { errorText, ipc, type KeyRow as Row, type Spend, type UsageSummary } from "../lib/ipc";
import { addedOn, ago, CREDITS, mask, money, openCodeId, OTHER, providerNote, usesAdminKey, usesBudget, utcDay } from "../lib/format";
import { ProviderMark } from "./ProviderMark";
import { CopyIcon } from "./Icons";
import { Limits, SpendFigures, totals, windowLabel } from "./PlanRows";
import { AdminKey, AlertThreshold, Budget, HelloSwitch, ManualBalance, Sparkline, Website } from "./KeyExtras";
import { PC, UNLOCK, isWindows } from "../lib/platform";

/** `until`: when the clipboard is cleared (ms), or null for never. */
export type CopyState = { until: number | null } | null;

interface Props {
  row: Row;
  expanded: boolean;
  unlocked: boolean;
  copy: CopyState;
  onCopy: () => Promise<void>;
  /** True while a refresh of this row is in flight. */
  refreshing: boolean;
  onRefresh: () => void;
  /** The OpenCode row's spend, when it is on the panel. */
  openCode: Spend[] | null;
  onToggle: () => void;
  onChanged: (row: Row) => void;
  onRemoved: (id: number) => void;
  /** Drag handle props from the sortable list (manual order only). */
  dragHandle?: React.ReactNode;
}

export function ClearsIn({ until }: { until: number }) {
  return <>clears in {useSecondsLeft(until)}s</>;
}

export function KeyRow({ row, expanded, unlocked, copy, onCopy, refreshing, onRefresh, openCode, onToggle, onChanged, onRemoved, dragHandle }: Props) {
  const mine = openCode?.filter((s) => s.provider === openCodeId(row.providerId)) ?? [];
  const via = mine.length > 0 ? totals(mine) : null;
  const isPlan = row.providerClass === "P";
  const noFigures = isPlan || !!(row.usage && isEmpty(row.usage));
  const [editing, setEditing] = useState(false);
  const [label, setLabel] = useState(row.label);
  const [confirmRemove, setConfirmRemove] = useState(false);
  const [revealed, setRevealed] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [copying, setCopying] = useState(false);
  const inputRef = useRef<HTMLInputElement>(null);
  const openRef = useRef(expanded);
  openRef.current = expanded;

  // Re-mask whenever the row closes or the vault locks.
  useEffect(() => {
    if (!expanded) {
      setEditing(false);
      setConfirmRemove(false);
      setRevealed(null);
      setError(null);
    }
  }, [expanded]);
  useEffect(() => {
    if (!unlocked) setRevealed(null);
  }, [unlocked]);
  // Nor does a hidden panel keep a key on screen.
  useEffect(() => {
    const mask = () => {
      if (document.visibilityState !== "visible") setRevealed(null);
    };
    document.addEventListener("visibilitychange", mask);
    return () => document.removeEventListener("visibilitychange", mask);
  }, []);

  useEffect(() => {
    if (editing) inputRef.current?.select();
  }, [editing]);

  async function copyKey() {
    setCopying(true);
    setError(null);
    try {
      await onCopy();
    } catch (e) {
      setError(errorText(e));
    } finally {
      setCopying(false);
    }
  }

  async function reveal() {
    setBusy(true);
    setError(null);
    try {
      const key = await ipc.revealKey(row.id);
      // Closed, or locked again, while Windows Hello was asking: stay masked.
      if (openRef.current && (await ipc.lockStatus()).unlocked) setRevealed(key);
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  }

  function openBilling() {
    setError(null);
    ipc.openBilling(row.id).catch((e) => setError(errorText(e)));
  }

  async function saveLabel() {
    if (label.trim() === row.label) return setEditing(false);
    setBusy(true);
    try {
      onChanged(await ipc.renameKey(row.id, label));
      setEditing(false);
      setError(null);
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  }

  async function remove() {
    setBusy(true);
    try {
      await ipc.removeKey(row.id);
      onRemoved(row.id);
    } catch (e) {
      setError(errorText(e));
      setBusy(false);
    }
  }

  return (
    <div className={`row${expanded ? " open" : ""}${copy ? " copied" : ""}${row.usage?.low ? " low" : ""}`}>
      <div className="row-line">
        {dragHandle}
        <button className="row-main" onClick={onToggle} aria-expanded={expanded}>
          <ProviderMark id={row.providerId} name={row.providerName} image={row.logo} />
          <span className="row-text">
            <span className="row-top">
              <span className="provider">{row.providerName}</span>
              {row.tracked && !row.validated && <span className="dot warn" title="Not validated with the provider yet" />}
            </span>
            <span className="label">{row.label}</span>
            {copy ? (
              <span className="copied-note" role="status">
                Copied — {copy.until === null ? "stays on clipboard" : <ClearsIn until={copy.until} />}
              </span>
            ) : (
              <span className="masked">
                {mask(row.last4)}
                {(row.tracked || row.usage) && <Freshness row={row} refreshing={refreshing} unlocked={unlocked} />}
              </span>
            )}
          </span>
          <Figures row={row} via={via} />
        </button>
        <button
          className="icon-btn copy-btn"
          onClick={copyKey}
          disabled={copying}
          title={unlocked ? "Copy key" : `Copy key (asks for ${UNLOCK})`}
          aria-label={`Copy ${row.providerName} key`}
        >
          {copying ? <span className="spinner" aria-hidden="true" /> : <CopyIcon />}
        </button>
      </div>

      {!expanded && error && <p className="error row-error" role="alert">{error}</p>}

      {expanded && (
        <div className="detail">
          <dl>
            <dt>Label</dt>
            <dd>
              {editing ? (
                <form
                  className="inline-edit"
                  onSubmit={(e) => {
                    e.preventDefault();
                    saveLabel();
                  }}
                >
                  <input
                    ref={inputRef}
                    value={label}
                    maxLength={80}
                    onChange={(e) => setLabel(e.target.value)}
                    onKeyDown={(e) => {
                      if (e.key === "Escape") {
                        setLabel(row.label);
                        setEditing(false);
                      }
                    }}
                    disabled={busy}
                  />
                  <button type="submit" className="btn small" disabled={busy}>Save</button>
                </form>
              ) : (
                <button className="link" onClick={() => setEditing(true)}>{row.label} — edit</button>
              )}
            </dd>
            <dt>Key</dt>
            <dd>
              {revealed !== null ? (
                <span className="revealed">
                  <span className="mono wrap revealed-key">{revealed}</span>
                  <button className="link small-link" onClick={() => setRevealed(null)}>Hide</button>
                </span>
              ) : (
                <span className="revealed">
                  <span className="mono">{mask(row.last4)}</span>
                  <button className="link small-link" onClick={reveal} disabled={busy}>
                    {unlocked ? "Reveal" : isWindows ? "Reveal (Hello)" : "Reveal (asks first)"}
                  </button>
                </span>
              )}
            </dd>
            {row.tracked || row.usage ? (
              <UsageDetail row={row} refreshing={refreshing} onRefresh={onRefresh} />
            ) : (
              <>
                <dt>Tracking</dt>
                <dd>{row.providerId === OTHER ? "None — enter a balance below if it has one" : providerNote(row.providerId, row.providerClass)}</dd>
              </>
            )}
            {(row.providerId !== OTHER || row.customBaseUrl) && (
              <>
                <dt>{isPlan ? "Plan" : row.providerId === OTHER ? "Open" : "Top up"}</dt>
                <dd>
                  <button className="link top-up" onClick={openBilling} title="Opens in your browser">
                    {row.providerId === OTHER ? "Website" : row.providerId === "meta" ? "Developer dashboard" : "Billing page"} ↗
                  </button>
                </dd>
              </>
            )}
            {via && (
              <>
                <dt>Via OpenCode</dt>
                <dd>
                  {money(via.days30)}
                  <span className="prov-tag derived">estimate</span>
                  <span className="sub"> in 30 days, {money(via.days7)} in 7. Only counts use through OpenCode on this {PC}.</span>
                </dd>
              </>
            )}
            {isWindows && (
              <>
                <dt>Protection</dt>
                <dd>
                  <HelloSwitch row={row} onChanged={onChanged} />
                </dd>
              </>
            )}
            {usesAdminKey(row.providerId) ? (
              <AdminKey row={row} onChanged={onChanged} />
            ) : null}
            {(usesBudget(row.providerId) || row.usage?.leftKind === "budget") && <Budget row={row} onChanged={onChanged} />}
            {!row.tracked && <ManualBalance row={row} onChanged={onChanged} />}
            {(row.usage || row.tracked) && !noFigures && <AlertThreshold row={row} onChanged={onChanged} />}
            {row.providerId === OTHER && <Website row={row} onChanged={onChanged} />}
            <dt>Added</dt>
            <dd>{addedOn(row.createdAt)}</dd>
          </dl>

          {row.usage && !noFigures && <Sparkline row={row} />}

          {error && <p className="error" role="alert">{error}</p>}

          {confirmRemove ? (
            <div className="confirm">
              <p>Remove this key from the vault? It can't be recovered here — you'd paste it again from {row.providerName}.</p>
              <div className="actions">
                <button className="btn danger" onClick={remove} disabled={busy}>Remove key</button>
                <button className="btn ghost" onClick={() => setConfirmRemove(false)} disabled={busy}>Cancel</button>
              </div>
            </div>
          ) : (
            <div className="actions">
              <button className="btn ghost danger-text" onClick={() => setConfirmRemove(true)}>Remove…</button>
            </div>
          )}
        </div>
      )}
    </div>
  );
}

/** Checked, but this key may not read any figures (a Cloudflare DNS token). */
const isEmpty = (u: UsageSummary) => u.leftKind === "none" && u.limits.length === 0 && u.week === null && u.month === null && u.today === null;

function leftTitle(u: UsageSummary): string {
  if (u.leftKind === "limit" && u.currency === CREDITS)
    return `Credits left of ${money(u.limit, u.currency)} this billing period`;
  if (u.leftKind === "limit") return `Remaining on this key's ${money(u.limit, u.currency)} cap`;
  if (u.leftKind === "none") return u.note ?? "Not exposed to this key";
  if (u.leftKind === "budget")
    return u.budget === null
      ? "Set a monthly budget to see what's left"
      : `${money(u.spent, u.currency)} spent of a ${money(u.budget, u.currency)} monthly budget (${u.orgWide ? "the whole account" : "this key"})`;
  return u.source === "manual" ? "Balance you entered" : "Account balance";
}

const BASIS: Record<string, string> = {
  rolling: "Last 7 days, reported by the provider",
  rollingDerived: "Last 7 days, derived from this app's snapshots",
  calendar: "Since Monday 00:00 UTC — rolling 7 days needs a week of history",
  derived: "Last 7 days, derived from balance drops; top-ups excluded",
  manual: "Last 7 days, from the drops between balances you entered",
};

/** Every figure says whether it is exact, derived or manual. */
export function provenance(u: UsageSummary): "exact" | "derived" | "manual" {
  if (u.source === "manual" || u.weekBasis === "manual") return "manual";
  if (u.weekBasis === "derived" || u.weekBasis === "rollingDerived") return "derived";
  return "exact";
}

const shortDay = (iso: string) => new Date(iso).toLocaleDateString(undefined, { month: "short", day: "numeric" });

/** Where a balance-drop figure starts, when that is well over 7 days back. */
function longSince(u: UsageSummary | null): string | null {
  const days = u?.weekSince ? (Date.now() - new Date(u.weekSince).getTime()) / 86400_000 : 0;
  return days > 8 ? u!.weekSince : null;
}

function leftLabel(u: UsageSummary | null): string {
  if (u?.leftKind === "limit") return u.currency === CREDITS ? "left" : "cap left";
  if (u?.leftKind === "budget") return u.budget === null ? "month" : "budget left";
  return "left";
}

function leftValue(u: UsageSummary): string {
  if (u.leftKind === "none") return "no cap";
  if (u.leftKind === "budget" && u.budget === null) return money(u.spent, u.currency);
  return money(u.left, u.currency);
}

function Figures({ row, via }: { row: Row; via: { days7: number; days30: number } | null }) {
  const u = row.usage;
  if (u && u.limits.length > 0) return <Limits limits={u.limits} stale={row.lastError !== null} />;
  if (row.providerClass === "P" || (u && isEmpty(u))) return null;
  // No billing API and no balance entered: OpenCode's estimate beats a dash.
  if (!row.tracked && !u && via) return <SpendFigures {...via} title={`Estimated by OpenCode, for what you did in it on this ${PC}`} />;
  // Most other APIs have no balance to show; one appears once it is entered.
  if (!row.tracked && !u && row.providerId === OTHER) return null;
  if (!row.tracked && !u) {
    return (
      <span className="figures" title="No live figures — enter a balance in the detail view">
        <span className="fig"><span className="fig-k">left</span><span className="fig-v dim">—</span></span>
        <span className="fig"><span className="fig-k">week</span><span className="fig-v dim">—</span></span>
      </span>
    );
  }
  const stale = row.lastError !== null;
  const prov = u ? provenance(u) : null;
  return (
    <span className={`figures${stale ? " stale" : ""}`}>
      <span className="fig" title={u ? leftTitle(u) : "Not checked yet"}>
        <span className="fig-k">{leftLabel(u)}</span>
        <span className={`fig-v${u?.low ? " amber" : ""}`}>{!u ? "…" : leftValue(u)}</span>
      </span>
      <span className="fig" title={longSince(u) ? "Balance drops since the last balance before this one; top-ups excluded" : u?.weekBasis ? BASIS[u.weekBasis] : "Not enough history yet"}>
        <span className="fig-k">
          {u?.weekBasis === "calendar" ? "since Mon" : longSince(u) ? `since ${shortDay(longSince(u)!)}` : "7 days"}
          {prov && prov !== "exact" && <span className={`prov ${prov}`}>{prov === "derived" ? "≈" : "m"}</span>}
        </span>
        <span className="fig-v">{!u ? "…" : u.week === null ? "—" : money(u.week, u.currency)}</span>
      </span>
    </span>
  );
}

/** The stored key refresh uses needs Windows Hello. */
function waitsForHello(row: Row): boolean {
  return usesAdminKey(row.providerId) ? !!row.adminBound : row.bound;
}

function Freshness({ row, refreshing, unlocked }: { row: Row; refreshing: boolean; unlocked: boolean }) {
  if (refreshing) return <span className="fresh"> · updating…</span>;
  if (row.tracked && waitsForHello(row) && !unlocked) {
    return (
      <span className="fresh" title="This key needs Windows Hello, so its figures update while the vault is unlocked">
        {" "}· {ago(row.usage?.asOf ?? row.lastCheckedAt)}, updates when unlocked
      </span>
    );
  }
  if (row.lastError) {
    return (
      <span className="fresh warn" title={row.lastError}>
        {" "}· stale{row.usage ? `, ${ago(row.usage.asOf)}` : ""}
      </span>
    );
  }
  return <span className="fresh"> · {ago(row.usage?.asOf ?? row.lastCheckedAt)}</span>;
}

function UsageDetail({ row, refreshing, onRefresh }: { row: Row; refreshing: boolean; onRefresh: () => void }) {
  const u = row.usage;
  const c = u?.currency ?? "USD";
  const rollingFrom = u ? new Date(new Date(u.historySince).getTime() + 7 * 86400_000) : null;
  return (
    <>
      {u && u.limits.length > 0 && (
        <>
          {u.limits.map((l) => (
            <Fragment key={l.window}>
              <dt>{windowLabel(l.window)[0].toUpperCase() + windowLabel(l.window).slice(1)}</dt>
              <dd>
                {l.usedPct === null ? "—" : `${Math.round(l.usedPct)}% used`}
                {l.resetsAt && <span className="sub"> resets {new Date(l.resetsAt).toLocaleString(undefined, { weekday: "short", month: "short", day: "numeric", hour: "numeric", minute: "2-digit" })}</span>}
              </dd>
            </Fragment>
          ))}
        </>
      )}
      {u && isEmpty(u) && (
        <>
          <dt>Usage</dt>
          <dd className="sub">{u.note ?? "Nothing to show for this key."}</dd>
        </>
      )}
      {u && u.limits.length === 0 && !isEmpty(u) && (
        <>
          <dt>{u.leftKind === "limit" && c !== CREDITS ? "Cap left" : u.leftKind === "budget" ? "Spent" : "Left"}</dt>
          <dd>
            {u.leftKind === "budget" ? (
              u.budget === null ? (
                <>
                  {money(u.spent, c)}
                  <span className="sub"> spent this month — set a budget below to see what's left</span>
                </>
              ) : (
                <>
                  {money(u.spent, c)}
                  <span className="sub"> spent of {money(u.budget, c)} — {money(u.left, c)} left this month</span>
                </>
              )
            ) : (
              <>
                {u.leftKind === "none" ? "—" : money(u.left, c)}
                <span className="sub">
                  {u.leftKind === "limit"
                    ? ` of ${money(u.limit, c)}${u.limitReset ? `, resets ${u.limitReset}` : ", never resets"}`
                    : u.source === "manual"
                      ? " entered by you"
                      : row.providerId === "cloudflare" ? " AI credits" : " account balance"}
                </span>
              </>
            )}
            {u.source === "manual" && <span className="prov-tag manual">manual</span>}
          </dd>
          <dt>{longSince(u) ? `Since ${shortDay(longSince(u)!)}` : "Last 7 days"}</dt>
          <dd>
            {u.rolling7 !== null ? money(u.rolling7, c) : "—"}
            {u.rolling7 !== null && <span className={`prov-tag ${provenance(u)}`}>{provenance(u)}</span>}
            <span className="sub">
              {u.rolling7 !== null
                ? u.weekBasis === "derived" || u.weekBasis === "manual"
                  ? `${u.weekSince ? ` since ${shortDay(u.weekSince)} (${longSince(u) ? "previous" : "first"} ${u.weekBasis === "manual" ? "entry" : "snapshot"})` : ""}, from balance drops`
                  : u.rolling7Derived
                    ? " from snapshots"
                    : " reported"
                : u.weekBasis === "derived" || u.weekBasis === "manual"
                  ? " needs two balances to compare"
                  : rollingFrom
                    ? ` from ${shortDay(rollingFrom.toISOString())}, once a week of history exists`
                    : ""}
            </span>
          </dd>
          {u.topUps !== null && u.topUps > 0 && (
            <>
              <dt>{c === CREDITS ? "Refills" : "Top-ups"}</dt>
              <dd>
                {money(u.topUps, c)}
                <span className="sub">
                  {c === CREDITS ? " restored by a period reset in the last 7 days — not counted as use" : " added in the last 7 days — not counted as use"}
                </span>
              </dd>
            </>
          )}
          <dt>This week</dt>
          <dd>
            {money(u.calendarWeek, c)}
            <span className="sub"> since {utcDay(u.weekStart)} (UTC)</span>
          </dd>
          {(u.today !== null || u.month !== null) && (
            <>
              <dt>Today / month</dt>
              <dd>
                {money(u.today, c)} / {money(u.month, c)}
                {u.orgWide && <span className="sub"> · whole {row.providerId === "cloudflare" ? "account" : "organization"}</span>}
              </dd>
            </>
          )}
          {u.completeThrough && (
            <>
              <dt>Complete to</dt>
              <dd className="sub">{new Date(u.completeThrough).toLocaleString()}</dd>
            </>
          )}
          {u.note && (
            <>
              <dt>Note</dt>
              <dd className="sub">{u.note}</dd>
            </>
          )}
        </>
      )}
      <dt>{u && isEmpty(u) ? "Checked" : "Updated"}</dt>
      <dd>
        <span className="revealed">
          <span>{refreshing ? "updating…" : ago(u?.asOf ?? null)}</span>
          {row.tracked && (
            <button className="link small-link" onClick={onRefresh} disabled={refreshing}>
              Refresh
            </button>
          )}
        </span>
      </dd>
      {row.lastError && (
        <>
          <dt>Last try</dt>
          <dd className="warn-text">
            {row.lastError} ({ago(row.lastCheckedAt)})
          </dd>
        </>
      )}
    </>
  );
}
