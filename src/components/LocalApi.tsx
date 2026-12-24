// The local API: one address for the user's apps, and the order of keys and
// models behind it. Its password is copied by Rust, like a key.
import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { errorText, ipc, type ApiStatus, type ApiStep, type KeyRow, type NewStep } from "../lib/ipc";
import { OTHER } from "../lib/format";

const asNew = (s: ApiStep): NewStep => ({ keyId: s.keyId, model: s.model, baseUrl: s.baseUrl });

function stateText(s: ApiStep): string | null {
  const again = s.retryMins ? `, asked again in ${s.retryMins} min` : "";
  if (s.state === "out") return `Out of credits${again}`;
  if (s.state === "rejected") return `Key rejected${again}`;
  if (s.state === "locked") return "Skipped until you unlock";
  return s.last ? "Answered last" : null;
}

export function LocalApi() {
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
  const set = (c: Partial<Pick<ApiStatus, "enabled" | "port" | "busyToo">>) =>
    run(() => ipc.localApiSet(c.enabled ?? api.enabled, c.port ?? api.port, c.busyToo ?? api.busyToo));
  function move(i: number, by: number) {
    const next = [...steps];
    [next[i], next[i + by]] = [next[i + by], next[i]];
    return save(next);
  }
  const skipped = api.steps.some((s) => s.state === "out" || s.state === "rejected");

  return (
    <>
      <h3 className="section">Local API</h3>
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
          <label className="toggle">
            <span>
              <span className="toggle-label">Also move on when one is busy</span>
              <span className="hint">For rate limits, outages and APIs that can't be reached.</span>
            </span>
            <input type="checkbox" role="switch" checked={api.busyToo} disabled={busy} onChange={(e) => set({ busyToo: e.target.checked })} />
          </label>
          <dl className="meta connect">
            <dt>Base URL</dt>
            <dd>
              <span className="mono wrap">{api.address}</span>
              <button className="link small-link" onClick={() => run(async () => { await navigator.clipboard.writeText(api.address); return "Address copied."; })}>Copy</button>
            </dd>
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
            For apps that let you set an OpenAI-compatible address. Only programs on this PC can reach it, and any that has
            this password can spend your credits.
          </p>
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
