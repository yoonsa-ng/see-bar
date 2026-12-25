// API Relay: one address for the user's apps, and the order of keys and
// models behind it. Its password is copied by Rust, like a key.
import { Fragment, useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { errorText, ipc, type ApiStatus, type ApiStep, type KeyRow, type NewStep } from "../lib/ipc";
import { money, OTHER } from "../lib/format";
import { CopyIcon } from "./Icons";
import { ClearsIn, type CopyState } from "./KeyRow";
import { ProviderMark } from "./ProviderMark";
import { PC, UNLOCK, isMac, isWindows } from "../lib/platform";

const asNew = (s: ApiStep): NewStep => ({ keyId: s.keyId, model: s.model, baseUrl: s.baseUrl });

function stateText(s: ApiStep): string | null {
  const again = s.retryMins ? `, asked again in ${s.retryMins} min` : "";
  if (s.state === "out") return `Out of credits${again}`;
  if (s.state === "rejected") return `Key rejected${again}`;
  if (s.state === "locked") return "Skipped until you unlock";
  return s.last ? "Answered last" : null;
}

const WHAT =
  "One address and key that all your AI apps can share. See Bar sends each request to your first model, and moves to the next when its credits run out.";

/** The week's total. Null when nothing that went through has a known cost. */
function weekOf(api: ApiStatus) {
  const sum = (f: (w: ApiStatus["week"][number]) => number) => api.week.reduce((n, w) => n + f(w), 0);
  const [replies, unpriced] = [sum((w) => w.replies), sum((w) => w.unpriced)];
  return {
    usd: replies > 0 && unpriced === replies ? null : sum((w) => w.usd),
    // Some of it is worked out from list prices, or missing.
    about: unpriced > 0 || api.week.some((w) => w.estimated),
    title: `What went through API Relay in the last 7 days: ${replies} ${replies === 1 ? "reply" : "replies"}${unpriced ? `, ${unpriced} without a known cost` : ""}. ≈ means some of it is estimated or unknown.`,
  };
}

/** Between the plans and the keys: "+ API Relay" until it is set up, then what it is doing. */
export function LocalApiRow({ open, stamp, unlocked, copy, onCopyKey, onCopyUrl }: {
  open: () => void;
  stamp: string;
  unlocked: boolean;
  /** The password is on the clipboard. */
  copy: CopyState;
  onCopyKey: () => Promise<void>;
  onCopyUrl: () => void;
}) {
  const [api, setApi] = useState<ApiStatus | null>(null);
  const [urlCopied, setUrlCopied] = useState<string | null>(null);
  const [copying, setCopying] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  useEffect(() => {
    if (!urlCopied) return;
    const t = window.setTimeout(() => setUrlCopied(null), 4000);
    return () => window.clearTimeout(t);
  }, [urlCopied]);
  // `stamp` changes when a sheet closes or a key goes: both can change the order.
  useEffect(() => {
    const load = () => ipc.localApi().then(setApi).catch(() => {});
    const onVisible = () => document.visibilityState === "visible" && load();
    load();
    document.addEventListener("visibilitychange", onVisible);
    const uns = [listen("local-api-changed", load), listen("lock-changed", load)];
    return () => {
      document.removeEventListener("visibilitychange", onVisible);
      uns.forEach((u) => u.then((f) => f()));
    };
  }, [stamp]);

  if (!api) return null;
  const fresh = !api.enabled && api.steps.length === 0;
  const next = api.steps.find((s) => s.state === "ready");
  const [text, tone] = fresh
    ? ["One address for all your apps", ""]
    : api.error
      ? ["Not running. Click to see why.", "warn"]
      : api.enabled && api.steps.length === 0
        ? ["No models yet", "warn"]
        : api.enabled && !next
          ? ["No model can answer", "warn"]
          : [`${api.enabled ? "" : "Off · "}${next ? `${next.providerName} · ${next.model}` : "no model ready"}`, ""];
  // With other PCs let in, their address works on this PC too.
  const url = api.lanAddresses.find((a) => !a.tailscale)?.url ?? api.address;
  const tailnet = api.lanAddresses.find((a) => a.tailscale)?.url;
  const week = weekOf(api);

  async function copyUrl(url: string, name: string) {
    setErr(null);
    try {
      await navigator.clipboard.writeText(url);
      onCopyUrl();
      setUrlCopied(name);
    } catch (e) {
      setErr(errorText(e));
    }
  }
  async function copyPassword() {
    setCopying(true);
    setErr(null);
    try {
      await onCopyKey();
      setUrlCopied(null);
    } catch (e) {
      setErr(errorText(e));
    } finally {
      setCopying(false);
    }
  }

  return (
    <section className={`row api-row${copy || urlCopied ? " copied" : ""}`} aria-label="API Relay">
      <div className="row-line">
        <button className="row-main" onClick={open} title={next && !fresh ? `${WHAT}\n\nNext to answer: ${next.providerName} · ${next.model}` : WHAT}>
          <ProviderMark id="see-bar" name="See Bar" />
          <span className="row-text">
            <span className="row-top">
              <strong>{fresh ? "+ API Relay" : "API Relay"}</strong>
              {!fresh && <span className={`dot ${tone || (api.enabled ? "unlocked" : "locked")}`} />}
            </span>
            {copy ? (
              <span className="copied-note" role="status">
                Key copied — {copy.until === null ? "stays on clipboard" : <ClearsIn until={copy.until} />}
              </span>
            ) : urlCopied ? (
              <span className="copied-note" role="status">{urlCopied} copied</span>
            ) : (
              <span className={`sub small${tone === "warn" ? " warn-text" : ""}`}>{text}</span>
            )}
          </span>
          {!fresh && (
            <span className="figures" title={week.title}>
              <span className="fig">
                <span className="fig-k">7 days{week.about && <span className="prov derived">≈</span>}</span>
                <span className="fig-v">{money(week.usd)}</span>
              </span>
            </span>
          )}
        </button>
        {!fresh && (
          <span className="api-copy">
            <CopyIcon />
            <button onClick={() => copyUrl(url, "URL")} title={`Copy the address: ${url}`} aria-label="Copy API Relay's address">URL</button>
            {tailnet && (
              <button onClick={() => copyUrl(tailnet, "Tailnet URL")} title={`Copy the Tailscale address, which is encrypted: ${tailnet}`} aria-label="Copy API Relay's Tailscale address">Tailnet</button>
            )}
            <button onClick={copyPassword} disabled={copying}
              title={unlocked ? "Copy the API key" : `Copy the API key (asks for ${UNLOCK})`} aria-label="Copy API Relay's key">Key</button>
          </span>
        )}
      </div>
      {err && <p className="error row-error" role="alert">{err}</p>}
    </section>
  );
}

/** API Relay on its own page, from the row in the list. */
export function LocalApiSlideOver({ onClose }: { onClose: () => void }) {
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);
  return (
    <div className="slideover" role="dialog" aria-label="API Relay">
      <header className="so-head">
        <h2>API Relay</h2>
        <button className="btn ghost small" onClick={onClose}>Done</button>
      </header>
      <div className="so-body form">
        <LocalApi titled />
      </div>
    </div>
  );
}

/** `titled`: the page around it already says what this is. */
export function LocalApi({ titled = false }: { titled?: boolean }) {
  const [api, setApi] = useState<ApiStatus | null>(null);
  const [keys, setKeys] = useState<KeyRow[]>([]);
  const [adding, setAdding] = useState(false);
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [note, setNote] = useState<string | null>(null);
  const [port, setPort] = useState("");

  useEffect(() => {
    const load = () => ipc.localApi().then((a) => {
      setApi(a);
      setPort(String(a.port));
    }).catch((e) => setErr(errorText(e)));
    load();
    // Keys that can chat: the provider has an API that fits, or the user names one.
    Promise.all([ipc.listKeys(), ipc.listProviders()])
      .then(([k, p]) => setKeys(k.filter((r) => p.find((x) => x.id === r.providerId)?.chat)))
      .catch((e) => setErr(errorText(e)));
    const uns = [listen("local-api-changed", load), listen("lock-changed", load)];
    return () => uns.forEach((u) => u.then((f) => f()));
  }, []);

  /** Runs one action; its result, if it is a status, is shown. */
  async function run(f: () => Promise<ApiStatus | string | void>) {
    setBusy(true);
    setErr(null);
    setNote(null);
    try {
      const r = await f();
      if (typeof r === "string") setNote(r);
      else if (r) {
        setApi(r);
        setPort(String(r.port));
      }
      return true;
    } catch (e) {
      setErr(errorText(e));
      return false;
    } finally {
      setBusy(false);
    }
  }

  if (!api) return err ? <p className="error" role="alert">{err}</p> : null;
  const steps = api.steps.map(asNew);
  const save = (next: NewStep[]) => run(() => ipc.localApiOrder(next));
  const set = (c: Partial<Pick<ApiStatus, "enabled" | "port" | "busyToo" | "lan">>) =>
    run(() => ipc.localApiSet({ enabled: api.enabled, port: api.port, busyToo: api.busyToo, lan: api.lan, ...c }));
  const copyAddress = (url: string) => run(async () => { await navigator.clipboard.writeText(url); return "Address copied."; });
  function move(i: number, by: number) {
    const next = [...steps];
    [next[i], next[i + by]] = [next[i + by], next[i]];
    return save(next);
  }
  const skipped = api.steps.some((s) => s.state === "out" || s.state === "rejected");

  return (
    <>
      {!titled && <h3 className="section">API Relay</h3>}
      <label className="toggle">
        <span>
          <span className="toggle-label">One address for your apps</span>
          <span className="hint">
            Requests go to the first model below. When its credits run out, See Bar moves to the next one and tells you.
          </span>
        </span>
        <input type="checkbox" role="switch" checked={api.enabled} disabled={busy} onChange={(e) => set({ enabled: e.target.checked })} />
      </label>
      {api.error && <p className="error" role="alert">{api.error}</p>}

      {api.steps.length > 0 && (
        <ol className="steps">
          {api.steps.map((s, i) => (
            <li key={s.id}>
              <span className="step-n">{i + 1}</span>
              <span className="step-text">
                <span className="step-model">{s.model}</span>
                <span className="sub">{s.providerName} · {s.label}</span>
                {stateText(s) && <span className={`sub${s.state === "ready" ? "" : " warn-text"}`}>{stateText(s)}</span>}
              </span>
              <span className="step-tools">
                <button className="link small-link" disabled={busy} title="Sends one tiny message, which costs a fraction of a cent"
                  onClick={() => run(async () => { await ipc.localApiTest(asNew(s)); return `${s.providerName} answered with ${s.model}.`; })}>Test</button>
                <button className="icon-btn" disabled={busy || i === 0} onClick={() => move(i, -1)} aria-label={`Move ${s.model} up`}>↑</button>
                <button className="icon-btn" disabled={busy || i === api.steps.length - 1} onClick={() => move(i, 1)} aria-label={`Move ${s.model} down`}>↓</button>
                <button className="icon-btn" disabled={busy} onClick={() => save(steps.filter((_, j) => j !== i))} aria-label={`Remove ${s.model}`}>✕</button>
              </span>
            </li>
          ))}
        </ol>
      )}
      {adding ? (
        <AddStep keys={keys} busy={busy} onCancel={() => setAdding(false)}
          onAdd={async (s) => { if (await save([...steps, s])) setAdding(false); }} />
      ) : (
        <div className="actions">
          <button className="btn small" onClick={() => setAdding(true)} disabled={busy || keys.length === 0}>+ Add a model</button>
          {skipped && <button className="btn ghost small" onClick={() => save(steps)} disabled={busy}>I topped up, try all again</button>}
        </div>
      )}
      {keys.length === 0 && <p className="hint">Add a key for a chat API first, such as OpenRouter or DeepSeek.</p>}

      {(api.enabled || api.steps.length > 0) && (
        <>
          {api.week.length > 0 && (
            <table className="spend" title={weekOf(api).title}>
              <thead>
                <tr><th>Model</th><th>Replies</th><th>7 days</th></tr>
              </thead>
              <tbody>
                {api.week.map((w) => (
                  <tr key={`${w.providerName}/${w.model}`}>
                    <td><span className="sub">{w.providerName} · </span>{w.model}</td>
                    <td>{w.replies}</td>
                    <td>{w.estimated || (w.unpriced > 0 && w.unpriced < w.replies) ? "≈ " : ""}{money(w.unpriced === w.replies ? null : w.usd)}</td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
          <label className="toggle">
            <span>
              <span className="toggle-label">Also move on when one is busy</span>
              <span className="hint">For rate limits, outages and APIs that can't be reached.</span>
            </span>
            <input type="checkbox" role="switch" checked={api.busyToo} disabled={busy} onChange={(e) => set({ busyToo: e.target.checked })} />
          </label>
          <label className="toggle">
            <span>
              <span className="toggle-label">Let other PCs on my network use it</span>
              <span className="hint">
                Only for a network you trust: prompts and the password aren't encrypted on the way, except over Tailscale.
              </span>
            </span>
            <input type="checkbox" role="switch" checked={api.lan} disabled={busy} onChange={(e) => set({ lan: e.target.checked })} />
          </label>
          <dl className="meta connect">
            <dt>Base URL</dt>
            <dd>
              <span className="mono wrap">{api.address}</span>
              <button className="link small-link" onClick={() => copyAddress(api.address)}>Copy</button>
            </dd>
            {api.lanAddresses.map((a) => (
              <Fragment key={a.url}>
                <dt>{a.tailscale ? "Over Tailscale" : "From other PCs"}</dt>
                <dd>
                  <span className="mono wrap">{a.url}</span>
                  <button className="link small-link" onClick={() => copyAddress(a.url)}>Copy</button>
                </dd>
              </Fragment>
            ))}
            <dt>API key</dt>
            <dd>
              <span className="mono">sb-••••</span>
              <button className="link small-link" disabled={busy}
                onClick={() => run(async () => {
                  const r = await ipc.localApiCopyPassword();
                  return r.clearsInSecs === null ? "Password copied." : `Password copied. It clears from the clipboard in ${r.clearsInSecs} s.`;
                })}>Copy</button>
              <button className="link small-link" disabled={busy} title="Apps with the old one stop working until you give them the new one"
                onClick={() => run(async () => { setApi(await ipc.localApiNewPassword()); return "New password made. Copy it into your apps again."; })}>Replace</button>
            </dd>
            <dt>Model</dt>
            <dd><span className="mono">{api.model}</span></dd>
            <dt>Port</dt>
            <dd>
              <form className="inline-edit port" onSubmit={(e) => { e.preventDefault(); set({ port: Number(port) }); }}>
                <input value={port} inputMode="numeric" maxLength={5} aria-label="Port" disabled={busy} onChange={(e) => setPort(e.target.value.replace(/\D/g, ""))} />
                {port !== String(api.port) && <button type="submit" className="btn small" disabled={busy || Number(port) < 1024 || Number(port) > 65535}>Save</button>}
              </form>
            </dd>
          </dl>
          <p className="hint">
            For apps that let you set an OpenAI-compatible address. {api.lan ? `Programs on this ${PC} and your network` : `Only programs on this ${PC}`} can
            reach it, and any that has this password can spend your credits.
          </p>
          {api.lan && (
            <p className="hint">
              {isWindows
                ? "Windows may ask once whether to allow See Bar on your network. If another PC can't connect, allow See Bar in Windows Firewall."
                : isMac
                  ? "Your Mac may ask once whether See Bar may take connections. If another computer can't connect, allow See Bar in System Settings › Network › Firewall."
                  : `If another PC can't connect, allow port ${api.port} in this PC's firewall.`}{" "}
              This {PC} has to be on, and its address can change when it restarts.
            </p>
          )}
        </>
      )}
      {err && <p className="error" role="alert">{err}</p>}
      {note && <p className="hint ok-text" role="status">{note}</p>}
    </>
  );
}

function AddStep({ keys, busy, onAdd, onCancel }: { keys: KeyRow[]; busy: boolean; onAdd: (s: NewStep) => void; onCancel: () => void }) {
  const [keyId, setKeyId] = useState(keys[0]?.id ?? 0);
  const [model, setModel] = useState("");
  const [base, setBase] = useState("");
  const [models, setModels] = useState<string[] | null>(null);
  const [msg, setMsg] = useState<string | null>(null);
  const key = keys.find((k) => k.id === keyId);
  const other = key?.providerId === OTHER;

  useEffect(() => {
    setModels(null);
    setMsg(null);
    setModel("");
    setBase(key?.customBaseUrl ?? "");
  }, [keyId]);

  async function look() {
    setMsg("Asking the provider…");
    try {
      const found = await ipc.localApiModels(keyId, other ? base : null);
      setModels(found);
      setMsg(found.length ? `${found.length} models. Type to search them.` : "It has no list to read. Type the model's name.");
    } catch (e) {
      setMsg(errorText(e));
    }
  }

  return (
    <form className="form add-step" onSubmit={(e) => { e.preventDefault(); onAdd({ keyId, model, baseUrl: other ? base : null }); }}>
      <label>
        Key
        <select value={keyId} onChange={(e) => setKeyId(Number(e.target.value))} disabled={busy}>
          {keys.map((k) => <option key={k.id} value={k.id}>{k.providerName} · {k.label}</option>)}
        </select>
      </label>
      {other && (
        <label>
          API address
          <input value={base} onChange={(e) => setBase(e.target.value)} placeholder="https://api.example.com/v1" spellCheck={false} disabled={busy} />
          <span className="hint">Your key is sent to this address. It must work like OpenAI's API.</span>
        </label>
      )}
      <label>
        Model
        <input list="local-api-models" value={model} onChange={(e) => setModel(e.target.value)} placeholder="As the provider writes it" spellCheck={false} disabled={busy} />
        <datalist id="local-api-models">{models?.map((m) => <option key={m} value={m} />)}</datalist>
      </label>
      {msg && <p className="hint" role="status">{msg}</p>}
      <div className="actions">
        <button type="submit" className="btn primary small" disabled={busy || !model.trim() || (other && !base.trim())}>Add</button>
        <button type="button" className="btn small" onClick={look} disabled={busy || (other && !base.trim())}>List models</button>
        <button type="button" className="btn ghost small" onClick={onCancel}>Cancel</button>
      </div>
    </form>
  );
}
