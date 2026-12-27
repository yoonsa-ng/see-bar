// Typed wrappers over the Rust commands: the panel's only IPC surface.
// Nothing returned here ever contains key material.
import { invoke } from "@tauri-apps/api/core";

export type ProviderClass = "A" | "A*" | "B" | "C" | "P";

export interface Provider {
  id: string;
  displayName: string;
  class: ProviderClass;
  baseUrl: string | null;
  needsAdminKey: boolean;
  /** Has a live adapter: checked on add, refreshed automatically. */
  tracked: boolean;
  /** Its keys can answer through API Relay. */
  chat: boolean;
  /** Where to get a key. Shown only: `openKeyPage` opens it. */
  keyUrl: string | null;
}

export type LeftKind = "balance" | "limit" | "none" | "budget";
export type WeekBasis = "rolling" | "rollingDerived" | "calendar" | "derived" | "manual";

/** Figures computed in Rust from the key's snapshots. */
export interface UsageSummary {
  left: number | null;
  currency: string;
  leftKind: LeftKind;
  limit: number | null;
  limitReset: string | null;
  /** Postpaid keys: the user's monthly budget and this month's spend. */
  budget: number | null;
  spent: number | null;
  week: number | null;
  weekBasis: WeekBasis | null;
  rolling7: number | null;
  rolling7Derived: boolean;
  calendarWeek: number | null;
  weekStart: string;
  /** Derived windows with shorter history start here. */
  weekSince: string | null;
  /** Top-ups in the last 7 days, excluded from use. */
  topUps: number | null;
  today: number | null;
  month: number | null;
  orgWide: boolean;
  completeThrough: string | null;
  source: "api" | "manual";
  /** Below the key's low-balance threshold. */
  low: boolean;
  asOf: string;
  historySince: string;
  /** Subscription keys: percent-used limits instead of money. */
  limits: Limit[];
  note: string | null;
}

export interface KeyRow {
  id: number;
  providerId: string;
  providerName: string;
  providerClass: ProviderClass;
  label: string;
  last4: string;
  kind: "inference" | "admin";
  validated: boolean;
  /** Other APIs: the website the user gave, and its logo as a data: URI. */
  customBaseUrl: string | null;
  logo: string | null;
  sortOrder: number;
  createdAt: string;
  tracked: boolean;
  /** OpenAI/Anthropic: last 4 of the vaulted admin key. */
  adminLast4: string | null;
  budget: number | null;
  lowBalanceThreshold: number | null;
  /** Needs a Windows Hello gesture to decrypt. */
  bound: boolean;
  /** OpenAI/Anthropic: whether the admin key needs Windows Hello. */
  adminBound: boolean | null;
  lastCheckedAt: string | null;
  /** Set when the last refresh failed: the figures shown are stale. */
  lastError: string | null;
  usage: UsageSummary | null;
}

export interface AddOutcome {
  row: KeyRow | null;
  /** The live check failed; nothing was saved. */
  checkError: string | null;
  /** Saved, with something to know (e.g. Hello protection was skipped). */
  note: string | null;
}

export interface NewKeyInput {
  providerId: string;
  label: string;
  secret: string;
  customName?: string;
  customBaseUrl?: string;
  /** Save without the live check. */
  skipCheck?: boolean;
  /** OpenAI/Anthropic: admin key for usage, vaulted separately. */
  adminSecret?: string;
  /** Postpaid monthly budget, USD. */
  budget?: number;
}

export interface Settings {
  width: number;
  alwaysOnTop: boolean;
  autoCollapse: boolean;
  launchAtLogin: boolean;
  unlockMinutes: number;
  /** 0 = never clear. */
  clipboardClearSecs: number;
  lockOnCollapse: boolean;
  /** 0 = off. */
  refreshMinutes: number;
  sortMode: SortMode;
}

export type SortMode = "manual" | "provider" | "lowestLeft";

export interface Point {
  day: string;
  value: number;
}

export interface LockStatus {
  unlocked: boolean;
  remainingSecs: number;
}

export interface CopyResult {
  clearsInSecs: number | null;
}

export interface DockState {
  docked: boolean;
  collapsed: boolean;
  autoCollapse: boolean;
  width: number;
}

export interface PanelState {
  settings: Settings;
  dock: DockState | null;
}

export const WIDTH_MIN = 300;
export const WIDTH_MAX = 700;

export const ipc = {
  listProviders: () => invoke<Provider[]>("list_providers"),
  listKeys: () => invoke<KeyRow[]>("list_keys"),
  addKey: (k: NewKeyInput) => invoke<AddOutcome>("add_key", { ...k }),
  renameKey: (id: number, label: string) => invoke<KeyRow>("rename_key", { id, label }),
  /** Changes another API's website and looks up its logo (null logo = none found). */
  setWebsite: (id: number, website: string | null) => invoke<KeyRow>("set_website", { id, website }),
  removeKey: (id: number) => invoke<void>("remove_key", { id }),
  vaultLocation: () => invoke<string>("vault_location"),
  getPanel: () => invoke<PanelState>("get_panel"),
  saveSettings: (settings: Settings) => invoke<PanelState>("save_settings", { settings }),
  dockHover: (on: boolean) => invoke<DockState | null>("dock_hover", { on }),
  dockPreviewWidth: (width: number) => invoke<void>("dock_preview_width", { width }),
  hidePanel: () => invoke<void>("hide_panel"),
  panelResting: (resting: boolean) => invoke<void>("panel_resting", { resting }),
  lockStatus: () => invoke<LockStatus>("lock_status"),
  /** Prompts Windows Hello if locked. */
  unlockVault: () => invoke<LockStatus>("unlock_vault"),
  lockVault: () => invoke<LockStatus>("lock_vault"),
  /** Prompts Windows Hello if locked; the key goes to the clipboard from Rust. */
  copyKey: (id: number) => invoke<CopyResult>("copy_key", { id }),
  /** Prompts Windows Hello if locked. The only call that returns key material. */
  revealKey: (id: number) => invoke<string>("reveal_key", { id }),
  /** Refreshes all tracked keys (or `ids`) now. */
  refreshKeys: (ids?: number[]) => invoke<number>("refresh_keys", { ids }),
  /** Refreshes keys older than 15 minutes (on expand). */
  refreshStale: () => invoke<number>("refresh_stale"),
  refreshStatus: () => invoke<{ running: boolean }>("refresh_status"),
  /** Checks the admin key with one cost call (unless skipCheck), then vaults it. */
  setAdminKey: (id: number, secret: string, skipCheck = false) =>
    invoke<AddOutcome>("set_admin_key", { id, secret, skipCheck }),
  removeAdminKey: (id: number) => invoke<KeyRow>("remove_admin_key", { id }),
  setBudget: (id: number, budget: number | null) => invoke<KeyRow>("set_budget", { id, budget }),
  setThreshold: (id: number, threshold: number | null) => invoke<KeyRow>("set_threshold", { id, threshold }),
  addManualBalance: (id: number, balance: number, currency: string) =>
    invoke<KeyRow>("add_manual_balance", { id, balance, currency }),
  keyHistory: (id: number) => invoke<Point[]>("key_history", { id }),
  reorderKeys: (ids: number[]) => invoke<void>("reorder_keys", { ids }),
  /** Windows Hello protection for the row's key, or (admin) its admin key. */
  setKeyBound: (id: number, admin: boolean, on: boolean) => invoke<KeyRow>("set_key_bound", { id, admin, on }),
  claudePlan: () => invoke<ClaudePlanState>("claude_plan"),
  claudePlanConnect: () => invoke<ClaudePlanState>("claude_plan_connect"),
  claudePlanDisconnect: () => invoke<ClaudePlanState>("claude_plan_disconnect"),
  claudePlanShow: (shown: boolean) => invoke<ClaudePlanState>("claude_plan_show", { shown }),
  /** Opens the provider's billing page (or another API's website) in the browser. */
  openBilling: (id: number) => invoke<void>("open_billing", { id }),
  /** Opens the page where you get a key for this provider, in the browser. */
  openKeyPage: (providerId: string) => invoke<void>("open_key_page", { providerId }),
  openClaudeUsage: () => invoke<void>("open_claude_usage"),
  planRow: (tool: PlanTool) => invoke<PlanRowState>("plan_row", { tool }),
  /** Adds a tool's row and checks it at once, or removes it. */
  planRowShow: (tool: PlanTool, shown: boolean) => invoke<PlanRowState>("plan_row_show", { tool, shown }),
  planRowCheck: (tool: PlanTool) => invoke<void>("plan_row_check", { tool }),
  localApi: () => invoke<ApiStatus>("local_api"),
  localApiSet: (s: Pick<ApiStatus, "enabled" | "port" | "busyToo" | "lan">) => invoke<ApiStatus>("local_api_set", s),
  /** Saves the whole order; also gives every step a fresh try. */
  localApiOrder: (steps: NewStep[]) => invoke<ApiStatus>("local_api_order", { steps }),
  localApiCopyPassword: () => invoke<CopyResult>("local_api_copy_password"),
  localApiNewPassword: () => invoke<ApiStatus>("local_api_new_password"),
  localApiModels: (keyId: number, baseUrl: string | null) => invoke<string[]>("local_api_models", { keyId, baseUrl }),
  /** Sends one tiny message; rejects with what went wrong. */
  localApiTest: (step: NewStep) => invoke<void>("local_api_test", { step }),
  /** Hello, then a save dialog. null = cancelled. */
  exportVault: (passphrase: string) => invoke<{ path: string; keys: number } | null>("export_vault", { passphrase }),
  /** Hello, then an open dialog. null = cancelled. */
  importVault: (passphrase: string) =>
    invoke<{ added: number; skipped: number; unbound: number; unsupported: number; exportedAt: string | null } | null>("import_vault", { passphrase }),
};

/** Commands reject with the Rust error's message string. */
export function errorText(e: unknown): string {
  return typeof e === "string" ? e : e instanceof Error ? e.message : "Something went wrong.";
}

/** API Relay: one key and model in the order apps are served from. */
export interface NewStep {
  keyId: number;
  model: string;
  /** Other APIs only. */
  baseUrl: string | null;
}
export interface ApiStep extends NewStep {
  id: number;
  providerId: string;
  providerName: string;
  label: string;
  bound: boolean;
  state: "ready" | "out" | "rejected" | "locked";
  retryMins: number | null;
  /** It answered the last request. */
  last: boolean;
}
export interface ApiStatus {
  enabled: boolean;
  running: boolean;
  error: string | null;
  port: number;
  address: string;
  /** Other PCs on the user's network may use it. */
  lan: boolean;
  lanAddresses: { url: string; tailscale: boolean }[];
  model: string;
  busyToo: boolean;
  steps: ApiStep[];
  /** What went through it in the last 7 days, by model. */
  week: { providerName: string; model: string; replies: number; unpriced: number; usd: number; estimated: boolean }[];
}

/** Rows that need no key, read from each tool's own program. */
export type PlanTool = "antigravity" | "codex" | "copilot" | "opencode";
export interface Limit {
  /** "5h", "weekly", "monthly", … */
  window: string;
  usedPct: number | null;
  /** Count-based limits: how many are left. */
  left: number | null;
  resetsAt: string | null;
}
export interface LimitGroup {
  name: string;
  limits: Limit[];
}
/** Estimated USD on one model. */
export interface Spend {
  /** OpenCode's provider id, e.g. "meta". */
  provider: string;
  model: string;
  days7: number;
  days30: number;
}
export interface PlanRowState {
  tool: PlanTool;
  shown: boolean;
  /** The tool is on this PC. */
  installed: boolean;
  checking: boolean;
  groups: LimitGroup[];
  spend: Spend[] | null;
  note: string | null;
  /** When the figures were read. */
  at: string | null;
  checkedAt: string | null;
  /** Why the last check failed; the figures are then older. */
  error: string | null;
}

/** Claude subscription usage via Claude Code. */
export interface PlanWindow {
  usedPct: number;
  resetsAt: string | null;
}
export interface PlanReading {
  fiveHour: PlanWindow | null;
  sevenDay: PlanWindow | null;
  at: string;
  model: string | null;
}
export interface ClaudePlanState {
  /** See Bar's plugin is installed in Claude Code. */
  connected: boolean;
  reading: PlanReading | null;
  /** Last time Claude Code reported, figures or not. */
  seenAt: string | null;
  /** The user added the Claude plan row. */
  shown: boolean;
}
