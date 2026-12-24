import { useSyncExternalStore } from "react";

// One clock for every "4m ago" in the panel, so they all redraw together.
// Each redraw wakes the whole web view, so the clock stops while the panel is
// hidden, and while nobody is using it: `ago` then gives the time of day
// ("at 4:52 PM"), which stays true without redrawing.
const EVERY_MS = 30_000;
const waiting = new Set<() => void>();
let timer: number | undefined;
let resting = false;
let now = 0;

function beat() {
  now += 1;
  waiting.forEach((f) => f());
}

function untilMidnight(): number {
  const d = new Date();
  return new Date(d.getFullYear(), d.getMonth(), d.getDate() + 1).getTime() - d.getTime() + 1000;
}

function schedule() {
  window.clearTimeout(timer);
  if (waiting.size === 0 || document.visibilityState !== "visible") return;
  // At midnight "at 4:52 PM" needs its day added.
  timer = window.setTimeout(() => {
    beat();
    schedule();
  }, resting ? untilMidnight() : EVERY_MS);
}

document.addEventListener("visibilitychange", () => {
  schedule();
  if (document.visibilityState === "visible") beat();
});

export const isResting = () => resting;

export function setResting(on: boolean) {
  if (on === resting) return;
  resting = on;
  beat();
  schedule();
}

function subscribe(f: () => void) {
  waiting.add(f);
  if (waiting.size === 1) schedule();
  return () => {
    waiting.delete(f);
    if (waiting.size === 0) schedule();
  };
}

/** Redraws the caller whenever a relative time may have changed. */
export const useClock = () => useSyncExternalStore(subscribe, () => now);
