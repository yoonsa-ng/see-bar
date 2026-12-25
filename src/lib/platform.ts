// What differs per system in the panel's wording. Rust decides what works.
const ua = navigator.userAgent;
export const isWindows = ua.includes("Windows");
export const isMac = !isWindows && ua.includes("Macintosh");

/** "on this …" */
export const PC = isMac ? "Mac" : "PC";

/** What unlocking asks for. */
export const UNLOCK = isWindows ? "Windows Hello" : isMac ? "Touch ID or your password" : "your password";

/** How stored keys are kept. */
export const SEALED = isWindows
  ? "encrypted with Windows DPAPI"
  : `encrypted with a key kept in your ${isMac ? "Mac's Keychain" : "desktop's keyring"}`;

export const capital = (s: string) => s[0].toUpperCase() + s.slice(1);
