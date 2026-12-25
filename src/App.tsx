import { PlanRows, reloadPlanRows, usePlanRow } from "./components/PlanRows";
import { ClaudePlanCard } from "./components/ClaudePlan";
import { ErrorBoundary } from "./components/ErrorBoundary";
import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import {
  errorText, ipc, WIDTH_MAX, WIDTH_MIN,
  type KeyRow as Row, type PanelState, type Provider,
} from "./lib/ipc";
import { KeyRow, type CopyState } from "./components/KeyRow";
import { AddSlideOver } from "./components/AddSlideOver";
import { LocalApiRow, LocalApiSlideOver } from "./components/LocalApi";
import { KeyList } from "./components/KeyList";
import { SettingsSlideOver } from "./components/SettingsSlideOver";
import { GearIcon, HideIcon, LockIcon, PinIcon, RefreshIcon } from "./components/Icons";
import { useClock } from "./lib/clock";
import { mmss, useLock, useSecondsLeft } from "./lib/lock";
import { useRest } from "./lib/rest";
import "./App.css";
import { UNLOCK, isMac } from "./lib/platform";

/** Stands in for a key's id: API Relay's password is copied the same way. */
const LOCAL_API = 0;
/** Delay before an auto-collapsed panel folds back after the pointer leaves. */
const COLLAPSE_DELAY_MS = 450;

export default function App() {
  const [keys, setKeys] = useState<Row[] | null>(null);
  const openCode = usePlanRow("opencode");
  const [providers, setProviders] = useState<Provider[]>([]);
  const [panel, setPanel] = useState<PanelState | null>(null);
  const [expanded, setExpanded] = useState<number | null>(null);
  const [sheet, setSheet] = useState<"add" | "settings" | "api" | null>(null);
  const [error, setError] = useState<string | null>(null);
  const lock = useLock();
  const [refreshing, setRefreshing] = useState(false);
  const [activeRow, setActiveRow] = useState<number | null>(null);
  useClock(); // keeps "4m ago" honest
  const [lockBusy, setLockBusy] = useState(false);
  // One key on the clipboard at a time: a new copy replaces the old countdown.
  const [copied, setCopied] = useState<{ id: number; until: number | null } | null>(null);
  // Not while a key could be on screen: a form, an open row, an open vault.
  // The folded tab shows none of those.
  const folded = panel?.dock?.collapsed ?? false;
  useRest(!lock.unlocked && (folded || (sheet === null && expanded === null)), folded);

  useEffect(() => {
    if (!copied || copied.until === null) return;
    const t = window.setTimeout(() => setCopied(null), copied.until - Date.now());
    return () => window.clearTimeout(t);
  }, [copied]);

  async function copyKey(id: number) {
    const r = id === LOCAL_API ? await ipc.localApiCopyPassword() : await ipc.copyKey(id);
    setCopied({ id, until: r.clearsInSecs === null ? null : Date.now() + r.clearsInSecs * 1000 });
    if (r.clearsInSecs === null) window.setTimeout(() => setCopied((c) => (c?.id === id ? null : c)), 3000);
  }

  function copyStateFor(id: number): CopyState {
    if (copied?.id !== id) return null;
    return { until: copied.until };
  }

  async function toggleLock() {
    setLockBusy(true);
    try {
      lock.apply(lock.unlocked ? await ipc.lockVault() : await ipc.unlockVault());
      setError(null);
    } catch (e) {
      setError(errorText(e));
    } finally {
      setLockBusy(false);
    }
  }

  useEffect(() => {
    Promise.all([ipc.listKeys(), ipc.listProviders(), ipc.getPanel()])
      .then(([k, p, s]) => {
        setKeys(k);
        setProviders(p);
        setPanel(s);
      })
      .catch((e) => setError(errorText(e)));
    const reload = () => ipc.listKeys().then(setKeys).catch((e) => setError(errorText(e)));
    ipc.refreshStatus().then((s) => setRefreshing(s.running)).catch(() => {});
    const uns = [
      listen("open-settings", () => setSheet("settings")),
      listen<number>("refresh-key", (e) => setActiveRow(e.payload)),
      listen("usage-updated", () => reload()),
      listen<{ running: boolean }>("refresh-state", (e) => {
        setRefreshing(e.payload.running);
        if (!e.payload.running) setActiveRow(null);
      }),
    ];
    // Coming back to the panel: catch up on what changed while it slept, and
    // refresh rows older than 15 min.
    const onVisible = () => {
      if (document.visibilityState !== "visible") return;
      reload();
      reloadPlanRows();
      ipc.refreshStatus().then((s) => setRefreshing(s.running)).catch(() => {});
      ipc.refreshStale().catch(() => {});
    };
    document.addEventListener("visibilitychange", onVisible);
    return () => {
      uns.forEach((u) => u.then((f) => f()));
      document.removeEventListener("visibilitychange", onVisible);
    };
  }, []);

  async function refreshAll(ids?: number[]) {
    try {
      await ipc.refreshKeys(ids);
    } catch (e) {
      setError(errorText(e));
    }
  }

  const closeSheet = useCallback(() => setSheet(null), []);
  const dock = panel?.dock ?? null;

  // ---- Auto-collapse: hover the tab to open, leave to fold back ----------
  const leaveTimer = useRef<number | undefined>(undefined);
  const busyRef = useRef(false);
  busyRef.current = sheet !== null;

  const setHover = useCallback(async (on: boolean) => {
    if (on) ipc.refreshStale().catch(() => {});
    const d = await ipc.dockHover(on);
    if (d) setPanel((p) => (p ? { ...p, dock: d } : p));
  }, []);

  const insideRef = useRef(true);
  const scheduleCollapse = useCallback(() => {
    window.clearTimeout(leaveTimer.current);
    leaveTimer.current = window.setTimeout(() => {
      const typing = document.activeElement instanceof HTMLInputElement;
      if (!insideRef.current && !busyRef.current && !typing) setHover(false);
    }, COLLAPSE_DELAY_MS);
  }, [setHover]);

  // A sheet closing with the pointer already gone should still fold the panel.
  useEffect(() => {
    if (dock?.autoCollapse && !dock.collapsed && sheet === null && !insideRef.current) scheduleCollapse();
  }, [sheet, dock?.autoCollapse, dock?.collapsed, scheduleCollapse]);

  useEffect(() => {
    if (!dock?.autoCollapse) return;
    const enter = () => {
      insideRef.current = true;
      window.clearTimeout(leaveTimer.current);
    };
    const leave = () => {
      insideRef.current = false;
      scheduleCollapse();
    };
    document.documentElement.addEventListener("mouseenter", enter);
    document.documentElement.addEventListener("mouseleave", leave);
    // A Mac tells the page about the pointer only while the panel has the
    // keyboard, so there Rust says it.
    const told = listen<boolean>("pointer-inside", (e) => {
      if (!e.payload) return leave();
      enter();
      if (dock.collapsed) setHover(true);
    });
    return () => {
      told.then((stop) => stop());
      document.documentElement.removeEventListener("mouseenter", enter);
      document.documentElement.removeEventListener("mouseleave", leave);
      window.clearTimeout(leaveTimer.current);
    };
  }, [dock?.autoCollapse, dock?.collapsed, scheduleCollapse, setHover]);

  async function togglePin() {
    if (!panel) return;
    try {
      setPanel(await ipc.saveSettings({ ...panel.settings, autoCollapse: !panel.settings.autoCollapse }));
    } catch (e) {
      setError(errorText(e));
    }
  }

  if (dock?.collapsed) {
    return (
      <button
        className="tab"
        onMouseEnter={() => setHover(true)}
        onClick={() => setHover(true)}
        aria-label="Open See Bar"
        title="See Bar"
      >
        <span className={`dot ${lock.unlocked ? "unlocked" : "locked"}`} />
        <span className="tab-text">See Bar</span>
      </button>
    );
  }

  return (
    <div className="panel">
      <header className="head" data-tauri-drag-region={dock && !dock.docked ? true : undefined}>
        <h1>See Bar</h1>
        <button
          className={`lock-pill${lock.unlocked ? " open" : ""}`}
          onClick={toggleLock}
          disabled={lockBusy}
          title={lock.unlocked ? "Lock now" : `Unlock with ${UNLOCK}`}
        >
          <LockIcon open={lock.unlocked} />
          {lockBusy && !lock.unlocked ? "Verifying…" : lock.unlocked ? <TimeLeft until={lock.deadline} /> : "Locked"}
        </button>
        <span className="head-tools">
          <button
            className={`icon-btn${refreshing ? " spinning" : ""}`}
            onClick={() => refreshAll()}
            disabled={refreshing}
            title={refreshing ? "Refreshing…" : "Refresh all"}
            aria-label="Refresh all"
          >
            <RefreshIcon />
          </button>
          {panel && (
            <button
              className="icon-btn"
              onClick={togglePin}
              title={panel.settings.autoCollapse ? isMac ? "Pin open" : "Pin open (keep the full strip)" : "Auto-collapse to a tab"}
              aria-pressed={!panel.settings.autoCollapse}
            >
              <PinIcon pinned={!panel.settings.autoCollapse} />
            </button>
          )}
          <button className="icon-btn" onClick={() => setSheet("settings")} title="Settings">
            <GearIcon />
          </button>
          <button className="icon-btn" onClick={() => ipc.hidePanel()} title={isMac ? "Hide (the menu bar icon brings it back)" : "Hide to tray (gives the strip back)"}>
            <HideIcon />
          </button>
        </span>
      </header>

      <main className="list-wrap">
        {error && <p className="error pad" role="alert">{error}</p>}

        <ErrorBoundary fallback={() => <p className="error pad" role="alert">The plan rows couldn't be drawn.</p>}>
          <ClaudePlanCard />
          <PlanRows />
        </ErrorBoundary>

        {keys && keys.length === 0 && (
          <div className="empty">
            <p>No keys yet — add your first.</p>
            <button className="btn primary" onClick={() => setSheet("add")}>Add a key</button>
          </div>
        )}

        {keys && keys.length > 0 && (
          <ErrorBoundary fallback={() => <p className="error pad" role="alert">The API Relay row couldn't be drawn.</p>}>
            <LocalApiRow
              open={() => setSheet("api")}
              stamp={`${sheet} ${keys.length}`}
              unlocked={lock.unlocked}
              copy={copyStateFor(LOCAL_API)}
              onCopyKey={() => copyKey(LOCAL_API)}
              onCopyUrl={() => setCopied(null)}
            />
          </ErrorBoundary>
        )}

        {keys && keys.length > 0 && (
          <KeyList
            rows={keys}
            mode={panel?.settings.sortMode ?? "manual"}
            onReorder={(ids) => {
              setKeys((ks) => ids.map((id) => ks!.find((k) => k.id === id)!).map((k, i) => ({ ...k, sortOrder: i })));
              ipc.reorderKeys(ids).catch((e) => setError(errorText(e)));
            }}
            render={(k, handle) => (
              <ErrorBoundary fallback={(retry) => (
                <div className="row">
                  <p className="error row-error" role="alert">
                    {k.providerName} — {k.label}: this row couldn't be drawn. The key is safe in the vault.{" "}
                    <button className="link small-link" onClick={retry}>Try again</button>
                  </p>
                </div>
              )}>
              <KeyRow
                row={k}
                dragHandle={handle}
                expanded={expanded === k.id}
                unlocked={lock.unlocked}
                copy={copyStateFor(k.id)}
                onCopy={() => copyKey(k.id)}
                refreshing={activeRow === k.id}
                openCode={openCode?.shown ? openCode.spend : null}
                onRefresh={() => refreshAll([k.id])}
                onToggle={() => setExpanded(expanded === k.id ? null : k.id)}
                onChanged={(r) => setKeys((ks) => ks!.map((x) => (x.id === r.id ? r : x)))}
                onRemoved={(id) => {
                  setKeys((ks) => ks!.filter((x) => x.id !== id));
                  setExpanded(null);
                }}
              />
              </ErrorBoundary>
            )}
          />
        )}
      </main>

      {keys && keys.length > 0 && (
        <footer className="foot">
          <button className="btn primary wide" onClick={() => setSheet("add")}>+ Add key</button>
        </footer>
      )}

      {sheet === "add" && (
        <AddSlideOver
          providers={providers}
          onClose={closeSheet}
          onAdded={(row, note) => {
            if (note) setError(note);
            setKeys((ks) => [...(ks ?? []), row]);
            setSheet(null);
          }}
        />
      )}
      {sheet === "api" && <LocalApiSlideOver onClose={closeSheet} />}
      {sheet === "settings" && panel && (
        <SettingsSlideOver panel={panel} onClose={closeSheet} onSaved={setPanel} onImported={() => ipc.listKeys().then(setKeys).catch((e) => setError(errorText(e)))} />
      )}

      {panel && dock && !dock.autoCollapse && (
        <ResizeHandle
          width={panel.settings.width}
          onCommit={async (width) => {
            try {
              setPanel(await ipc.saveSettings({ ...panel.settings, width }));
            } catch (e) {
              setError(errorText(e));
            }
          }}
        />
      )}
    </div>
  );
}

function TimeLeft({ until }: { until: number | null }) {
  return <>{mmss(useSecondsLeft(until))}</>;
}

/** Drag the panel's right edge: the window follows live; the reserved strip
 *  follows on release (one reflow of maximized windows, not hundreds). */
function ResizeHandle({ width, onCommit }: { width: number; onCommit: (w: number) => void }) {
  const drag = useRef<{ w: number; frame: number } | null>(null);
  const clamp = (x: number) => Math.round(Math.min(WIDTH_MAX, Math.max(WIDTH_MIN, x)));

  return (
    <div
      className="resize"
      role="separator"
      aria-orientation="vertical"
      aria-valuemin={WIDTH_MIN}
      aria-valuemax={WIDTH_MAX}
      aria-valuenow={width}
      title="Drag to resize"
      onPointerDown={(e) => {
        e.currentTarget.setPointerCapture(e.pointerId);
        drag.current = { w: width, frame: 0 };
      }}
      onPointerMove={(e) => {
        const d = drag.current;
        if (!d) return;
        d.w = clamp(e.clientX);
        if (!d.frame) {
          d.frame = requestAnimationFrame(() => {
            d.frame = 0;
            ipc.dockPreviewWidth(d.w);
          });
        }
      }}
      onPointerUp={() => {
        const d = drag.current;
        drag.current = null;
        if (d) {
          cancelAnimationFrame(d.frame);
          onCommit(d.w);
        }
      }}
    />
  );
}
