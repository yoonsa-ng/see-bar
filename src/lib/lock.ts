import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { ipc, type LockStatus } from "./ipc";

/** Lock state from Rust. `deadline` is when it ends (ms), for `useSecondsLeft`. */
export function useLock() {
  const [status, setStatus] = useState<{ unlocked: boolean; deadline: number | null }>({ unlocked: false, deadline: null });

  const apply = (s: LockStatus) =>
    setStatus({ unlocked: s.unlocked, deadline: s.unlocked ? Date.now() + s.remainingSecs * 1000 : null });

  useEffect(() => {
    ipc.lockStatus().then(apply).catch(() => {});
    const un = listen<LockStatus>("lock-changed", (e) => apply(e.payload));
    return () => {
      un.then((f) => f());
    };
  }, []);

  return { ...status, apply };
}

const left = (deadline: number | null) => (deadline === null ? 0 : Math.max(0, Math.ceil((deadline - Date.now()) / 1000)));

/** Whole seconds until `deadline`. Wakes once per second, as the number
 *  changes, and stops at 0. Use it in the smallest component that shows it. */
export function useSecondsLeft(deadline: number | null): number {
  const [secs, setSecs] = useState(() => left(deadline));
  useEffect(() => {
    let timer: number | undefined;
    const next = () => {
      const s = left(deadline);
      setSecs(s);
      if (s > 0) timer = window.setTimeout(next, deadline! - Date.now() - (s - 1) * 1000 + 5);
    };
    next();
    return () => window.clearTimeout(timer);
  }, [deadline]);
  return secs;
}

export const mmss = (secs: number) => `${Math.floor(secs / 60)}:${String(secs % 60).padStart(2, "0")}`;
