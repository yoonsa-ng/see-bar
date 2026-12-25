import { useEffect, useState } from "react";
import { errorText, ipc, WIDTH_MAX, WIDTH_MIN, type PanelState, type Settings } from "../lib/ipc";
import { Backup } from "./Backup";
import { LocalApi } from "./LocalApi";
import { UNLOCK, isMac, isWindows } from "../lib/platform";

interface Props {
  panel: PanelState;
  onClose: () => void;
  onSaved: (p: PanelState) => void;
  onImported: () => void;
}

export function SettingsSlideOver({ panel, onClose, onSaved, onImported }: Props) {
  const [s, setS] = useState<Settings>(panel.settings);
  const [error, setError] = useState<string | null>(null);
  const [vault, setVault] = useState("");
  const docked = panel.dock?.docked ?? false;

  useEffect(() => {
    ipc.vaultLocation().then(setVault).catch(() => {});
  }, []);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  async function save(next: Settings) {
    setS(next);
    try {
      onSaved(await ipc.saveSettings(next));
      setError(null);
    } catch (e) {
      setError(errorText(e));
      setS(s); // revert the control that failed
    }
  }

  return (
    <div className="slideover" role="dialog" aria-label="Settings">
      <header className="so-head">
        <h2>Settings</h2>
        <button className="btn ghost small" onClick={onClose}>Done</button>
      </header>
      <div className="so-body form">
        <label>
          <span className="row-between">
            Panel width <span className="mono">{s.width} px</span>
          </span>
          <input
            type="range"
            min={WIDTH_MIN}
            max={WIDTH_MAX}
            step={10}
            value={s.width}
            onChange={(e) => {
              const width = Number(e.target.value);
              setS({ ...s, width });
              ipc.dockPreviewWidth(width);
            }}
            onPointerUp={() => save(s)}
            onKeyUp={() => save(s)}
          />
          <span className="hint">You can also drag the panel's right edge.</span>
        </label>

        <Toggle
          label="Always on top"
          hint="Stay above other windows, not just the desktop."
          checked={s.alwaysOnTop}
          onChange={(v) => save({ ...s, alwaysOnTop: v })}
        />
        <Toggle
          label="Auto-collapse"
          hint={`Shrink to a 28 px tab; hover it to open. ${isMac ? "Keeps it off your other windows." : "Gives most of the strip back."}`}
          checked={s.autoCollapse}
          onChange={(v) => save({ ...s, autoCollapse: v })}
        />
        <Toggle
          label="Launch at login"
          hint={`Start See Bar when you sign in${isWindows ? " to Windows" : ""}.`}
          checked={s.launchAtLogin}
          onChange={(v) => save({ ...s, launchAtLogin: v })}
        />

        <h3 className="section">Usage</h3>
        <label className="toggle">
          <span>
            <span className="toggle-label">Refresh usage every</span>
            <span className="hint">While the app runs. Also on start, and on expand when older than 15 min.</span>
          </span>
          <select value={s.refreshMinutes} onChange={(e) => save({ ...s, refreshMinutes: Number(e.target.value) })}>
            {[15, 30, 60, 120, 240].map((m) => (
              <option key={m} value={m}>{m < 60 ? `${m} min` : `${m / 60} h`}</option>
            ))}
            <option value={0}>Off</option>
          </select>
        </label>
        <label className="toggle">
          <span>
            <span className="toggle-label">Order keys</span>
            <span className="hint">Manual keeps your drag order; the others sort live. Low keys lead "lowest left".</span>
          </span>
          <select value={s.sortMode} onChange={(e) => save({ ...s, sortMode: e.target.value as typeof s.sortMode })}>
            <option value="manual">Manual (drag)</option>
            <option value="provider">By provider</option>
            <option value="lowestLeft">Lowest left first</option>
          </select>
        </label>

        <h3 className="section">Security</h3>
        <label className="toggle">
          <span>
            <span className="toggle-label">Stay unlocked for</span>
            <span className="hint">After {isWindows ? "a Windows Hello check" : `it asks for ${UNLOCK}`}, before asking again.</span>
          </span>
          <select value={s.unlockMinutes} onChange={(e) => save({ ...s, unlockMinutes: Number(e.target.value) })}>
            {[1, 2, 3, 5, 10, 15].map((m) => (
              <option key={m} value={m}>{m} min</option>
            ))}
          </select>
        </label>
        <label className="toggle">
          <span>
            <span className="toggle-label">Clear copied key after</span>
            <span className="hint">Only if the clipboard still holds that key.</span>
          </span>
          <select
            value={s.clipboardClearSecs}
            onChange={(e) => save({ ...s, clipboardClearSecs: Number(e.target.value) })}
          >
            {[10, 20, 30, 45, 60, 90, 120].map((v) => (
              <option key={v} value={v}>{v} s</option>
            ))}
            <option value={0}>Never</option>
          </select>
        </label>
        <Toggle
          label="Lock when the panel collapses"
          hint="Applies with auto-collapse on."
          checked={s.lockOnCollapse}
          onChange={(v) => save({ ...s, lockOnCollapse: v })}
        />

        {error && <p className="error" role="alert">{error}</p>}

        <LocalApi />

        <Backup onImported={onImported} />

        <dl className="meta">
          <dt>Docking</dt>
          <dd>{docked ? "Left edge, space reserved" : "Off (started with --no-dock)"}</dd>
          <dt>Vault</dt>
          <dd className="mono wrap">{vault}</dd>
        </dl>
      </div>
    </div>
  );
}

function Toggle(props: { label: string; hint: string; checked: boolean; onChange: (v: boolean) => void }) {
  return (
    <label className="toggle">
      <span>
        <span className="toggle-label">{props.label}</span>
        <span className="hint">{props.hint}</span>
      </span>
      <input type="checkbox" role="switch" checked={props.checked} onChange={(e) => props.onChange(e.target.checked)} />
    </label>
  );
}
