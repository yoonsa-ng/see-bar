// Encrypted export/import. The passphrase goes to Rust; Rust asks for
// Windows Hello, opens the file dialog, and reads or writes the file. Keys
// never reach this page.
import { useState } from "react";
import { errorText, ipc } from "../lib/ipc";
import { UNLOCK, isWindows } from "../lib/platform";

const MIN = 12;

export function Backup({ onImported }: { onImported: () => void }) {
  const [mode, setMode] = useState<"export" | "import" | null>(null);
  const [pass, setPass] = useState("");
  const [again, setAgain] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const [done, setDone] = useState<string | null>(null);

  function open(m: "export" | "import") {
    setMode(m);
    setPass("");
    setAgain("");
    setErr(null);
    setDone(null);
  }

  async function run(e: React.FormEvent) {
    e.preventDefault();
    setErr(null);
    if (mode === "export") {
      if (pass.length < MIN) return setErr(`Use at least ${MIN} characters.`);
      if (pass !== again) return setErr("The passphrases don't match.");
    }
    setBusy(true);
    try {
      if (mode === "export") {
        const r = await ipc.exportVault(pass);
        if (r) {
          setDone(`Saved ${r.keys} key${r.keys === 1 ? "" : "s"} to ${r.path}. Keep the passphrase somewhere safe: without it the file can't be opened.`);
          setMode(null);
        }
      } else {
        const r = await ipc.importVault(pass);
        if (r) {
          const parts = [`Added ${r.added}`];
          if (r.skipped) parts.push(`skipped ${r.skipped} already here`);
          if (r.unsupported) parts.push(`left out ${r.unsupported} from services this version of See Bar doesn't know`);
          let msg = parts.join(", ") + ".";
          if (r.unbound && isWindows) msg += ` ${r.unbound} key${r.unbound === 1 ? " was" : "s were"} saved without Windows Hello protection; turn it on in the key's details.`;
          setDone(msg);
          setMode(null);
          onImported();
        }
      }
    } catch (x) {
      setErr(errorText(x));
    } finally {
      setPass("");
      setAgain("");
      setBusy(false);
    }
  }

  return (
    <>
      <h3 className="section">Backup</h3>
      <p className="hint">
        An export holds every key, encrypted with a passphrase you choose, so you can move the vault to another PC. Both
        directions ask for {UNLOCK}.
      </p>
      {mode === null ? (
        <div className="actions">
          <button className="btn ghost" onClick={() => open("export")}>Export…</button>
          <button className="btn ghost" onClick={() => open("import")}>Import…</button>
        </div>
      ) : (
        <form className="form backup-form" onSubmit={run} autoComplete="off">
          <label>
            {mode === "export" ? "New passphrase" : "Export passphrase"}
            <input type="password" value={pass} onChange={(e) => setPass(e.target.value)} autoFocus disabled={busy} />
          </label>
          {mode === "export" && (
            <label>
              Same passphrase again
              <input type="password" value={again} onChange={(e) => setAgain(e.target.value)} disabled={busy} />
            </label>
          )}
          {err && <p className="error" role="alert">{err}</p>}
          <div className="actions">
            <button className="btn primary" type="submit" disabled={busy || !pass}>
              {busy ? "Working…" : mode === "export" ? "Choose where to save" : "Choose the file"}
            </button>
            <button className="btn ghost" type="button" onClick={() => setMode(null)} disabled={busy}>Cancel</button>
          </div>
        </form>
      )}
      {done && <p className="hint ok-text" role="status">{done}</p>}
    </>
  );
}
