import { useEffect } from "react";
import { setResting } from "./clock";
import { ipc } from "./ipc";

// Long enough that a pointer passing by doesn't set it off: letting go costs
// about as much work as minutes of sitting idle.
const AFTER_MS = Number(import.meta.env.VITE_REST_MS ?? 120_000);
/** The folded tab has nothing to read, so it needn't wait as long. */
const FOLDED_AFTER_MS = 20_000;

/** Lets go of memory when nobody has touched the panel for a while, or right
 *  away once it is hidden (which also stops it until it shows). `allowed` is
 *  false while a key or form could be on screen: low memory may reach disk.
 *  It asks once per rest: new figures bring a little memory back, but asking
 *  again frees next to nothing and costs far more work than it saves. */
export function useRest(allowed: boolean, folded: boolean) {
  useEffect(() => {
    if (!allowed) return;
    let resting = false;
    let timer: number | undefined;
    const settle = () => {
      window.clearTimeout(timer);
      const visible = document.visibilityState === "visible";
      timer = window.setTimeout(() => {
        resting = true;
        if (visible) setResting(true);
        // The labels change first, or drawing them would bring the memory back.
        timer = window.setTimeout(() => ipc.panelResting(true).catch(() => {}), visible ? 1000 : 0);
      }, !visible ? 0 : folded ? Math.min(AFTER_MS, FOLDED_AFTER_MS) : AFTER_MS);
    };
    const wake = () => {
      if (!resting) return;
      resting = false;
      setResting(false);
      ipc.panelResting(false).catch(() => {});
    };
    const used = () => {
      wake();
      settle();
    };
    const root = document.documentElement;
    const events = ["pointerenter", "pointerleave", "pointerdown", "keydown", "wheel"] as const;
    events.forEach((e) => root.addEventListener(e, used, { passive: true }));
    document.addEventListener("visibilitychange", used);
    settle();
    return () => {
      events.forEach((e) => root.removeEventListener(e, used));
      document.removeEventListener("visibilitychange", used);
      window.clearTimeout(timer);
      wake();
    };
  }, [allowed, folded]);
}
