import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { ipc, type LockStatus } from "./ipc";

/** Lock state from Rust, with a local countdown between `lock-changed` events. */
export function useLock() {
  const [status, setStatus] = useState<LockStatus>({ unlocked: false, remainingSecs: 0 });
  const [deadline, setDeadline] = useState<number | null>(null);
  const [now, setNow] = useState(() => Date.now());

  const apply = (s: LockStatus) => {
    setStatus(s);
    setDeadline(s.unlocked ? Date.now() + s.remainingSecs * 1000 : null);
  };

  useEffect(() => {
    ipc.lockStatus().then(apply).catch(() => {});
    const un = listen<LockStatus>("lock-changed", (e) => apply(e.payload));
    return () => {
      un.then((f) => f());
    };
  }, []);

  useEffect(() => {
    if (deadline === null) return;
    const t = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(t);
  }, [deadline]);

  const remaining = deadline === null ? 0 : Math.max(0, Math.ceil((deadline - now) / 1000));
  return { unlocked: status.unlocked, remaining, apply };
}

export const mmss = (secs: number) => `${Math.floor(secs / 60)}:${String(secs % 60).padStart(2, "0")}`;
