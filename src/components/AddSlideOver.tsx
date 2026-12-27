import { useEffect, useMemo, useRef, useState } from "react";
import { errorText, ipc, type KeyRow, type PlanTool, type Provider } from "../lib/ipc";
import { adminKeyName, OTHER, parseAmount, providerNote, usesBudget } from "../lib/format";
import { ClaudePlanConnect } from "./ClaudePlan";
import { PLAN_TOOLS, PlanConnect } from "./PlanRows";
import { ProviderMark } from "./ProviderMark";
import { SEALED, capital, isWindows } from "../lib/platform";

interface Props {
  providers: Provider[];
  onClose: () => void;
  onAdded: (row: KeyRow, note: string | null) => void;
}

/** Which key to paste, where a service has more than one kind. */
const keyHint: Record<string, string> = {
  cloudflare:
    "Any API token works, but not the Global API Key. To see figures, give the token Billing Read (spend) or AI Gateway Read (AI credits). A DNS or zone token is just kept safe here.",
  "opencode-go": "Use the API key you use for OpenCode Go. It needs an active Go plan.",
  minimax: "Use your M Plan (or Token Plan) API key. A pay-as-you-go key has no plan limits.",
};

// Pick provider → paste key → one live check → label
// → save. OpenAI/Anthropic take an optional, separately vaulted admin key.
export function AddSlideOver({ providers, onClose, onAdded }: Props) {
  const [query, setQuery] = useState("");
  const [provider, setProvider] = useState<Provider | null>(null);
  // Not a key: limits or spend from a tool on this PC.
  const [plan, setPlan] = useState<"claude" | PlanTool | null>(null);
  const [label, setLabel] = useState("");
  const [secret, setSecret] = useState("");
  const [customName, setCustomName] = useState("");
  const [customBaseUrl, setCustomBaseUrl] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [checkError, setCheckError] = useState<string | null>(null);
  const [adminSecret, setAdminSecret] = useState("");
  const [budget, setBudget] = useState("");
  const searchRef = useRef<HTMLInputElement>(null);
  const keyRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    (provider ? keyRef : searchRef).current?.focus();
  }, [provider]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  const matches = useMemo(() => {
    const q = query.trim().toLowerCase();
    const known = providers.filter((p) => p.id !== OTHER);
    return q ? known.filter((p) => p.displayName.toLowerCase().includes(q) || p.id.includes(q)) : known;
  }, [providers, query]);

  const q = query.trim().toLowerCase();
  const showPlan = "claude plan pro max subscription anthropic".includes(q);
  const tools = PLAN_TOOLS.filter((t) => t.search.includes(q));
  const isCustom = provider?.id === OTHER;
  const other = providers.find((p) => p.id === OTHER);
  // "stripe.com" is a website and a name; "Stripe" is only a name.
  function addOther() {
    const typed = query.trim();
    const site = /^\S+\.\S+$/.test(typed);
    const host = typed.replace(/^\w+:\/\//, "").split("/")[0].split(".");
    const name = site ? host[host.length - 2] ?? typed : typed;
    setCustomName(name && name[0].toUpperCase() + name.slice(1));
    setCustomBaseUrl(site ? typed : "");
    setProvider(other ?? null);
  }
  const otherItem = other && (
    <li>
      <button className="catalog-item" onClick={addOther}>
        <span className="mark logo plus" aria-hidden="true">+</span>
        <span>
          <span className="provider">{query.trim() ? `Add “${query.trim()}”` : other.displayName}</span>
          <span className="hint">{providerNote(OTHER, other.class)}</span>
        </span>
      </button>
    </li>
  );
  const needsAdmin = provider?.needsAdminKey ?? false;
  // Checked live on save: gateways with their own key, admin providers only
  // when an admin key is given.
  const willCheck = !!provider?.tracked && (!needsAdmin || adminSecret.trim() !== "");

  /** Back to the list. Nothing typed for one provider may reach another. */
  function back() {
    setProvider(null);
    setPlan(null);
    setSecret("");
    setAdminSecret("");
    setBudget("");
    setError(null);
    setCheckError(null);
  }

  function openKeyPage(id: string) {
    setError(null);
    ipc.openKeyPage(id).catch((e) => setError(errorText(e)));
  }

  async function save(e: React.FormEvent | null, skipCheck = false) {
    e?.preventDefault();
    if (!provider) return;
    setError(null);
    setCheckError(null);
    const amount = needsAdmin && usesBudget(provider.id) ? parseAmount(budget) : null;
    if (amount === "bad") return setError("Enter the monthly budget as a number, zero or more.");
    setBusy(true);
    try {
      const out = await ipc.addKey({
        providerId: provider.id,
        label,
        secret,
        customName: isCustom ? customName : undefined,
        customBaseUrl: isCustom ? customBaseUrl : undefined,
        skipCheck,
        adminSecret: needsAdmin && adminSecret.trim() ? adminSecret : undefined,
        budget: amount ?? undefined,
      });
      if (out.row) {
        setSecret("");
        setAdminSecret("");
        onAdded(out.row, out.note);
        return;
      }
      setCheckError(out.checkError ?? "The provider didn't accept this key.");
    } catch (err) {
      setError(errorText(err));
    }
    setBusy(false);
  }

  return (
    <div className="slideover" role="dialog" aria-label="Add a key">
      <header className="so-head">
        {provider || plan ? (
          <button className="btn ghost small" onClick={back} disabled={busy}>
            ‹ Providers
          </button>
        ) : (
          <h2>Add a key</h2>
        )}
        <button className="btn ghost small" onClick={onClose} aria-label="Close">Close</button>
      </header>

      {plan === "claude" ? (
        <ClaudePlanConnect onDone={onClose} />
      ) : plan ? (
        <PlanConnect tool={plan} onDone={onClose} />
      ) : !provider ? (
        <div className="so-body">
          <input
            ref={searchRef}
            className="search"
            placeholder="Search, or type any website"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
          />
          <ul className="catalog">
            {!q && otherItem}
            {showPlan && (
              <li>
                <button className="catalog-item" onClick={() => setPlan("claude")}>
                  <ProviderMark id="claude" name="Claude" size={28} />
                  <span>
                    <span className="provider">Claude plan (Pro / Max)</span>
                    <span className="hint">Subscription limits via Claude Code — no key</span>
                  </span>
                </button>
              </li>
            )}
            {tools.map((t) => (
              <li key={`tool-${t.id}`}>
                <button className="catalog-item" onClick={() => setPlan(t.id)}>
                  <ProviderMark id={t.id} name={t.name} size={28} />
                  <span>
                    <span className="provider">{t.title}</span>
                    <span className="hint">{t.listHint}</span>
                  </span>
                </button>
              </li>
            ))}
            {matches.map((p) => (
              <li key={p.id}>
                <button className="catalog-item" onClick={() => setProvider(p)}>
                  <ProviderMark id={p.id} name={p.displayName} size={28} />
                  <span>
                    <span className="provider">{p.displayName}</span>
                    <span className="hint">{providerNote(p.id, p.class)}</span>
                  </span>
                </button>
              </li>
            ))}
            {q && otherItem}
          </ul>
        </div>
      ) : (
        <form className="so-body form" onSubmit={save} autoComplete="off">
          <div className="chosen">
            <ProviderMark id={provider.id} name={(isCustom && customName.trim()) || provider.displayName} />
            <div>
              <div className="provider">{(isCustom && customName.trim()) || provider.displayName}</div>
              <div className="hint">{providerNote(provider.id, provider.class)}</div>
            </div>
          </div>

          {isCustom && (
            <>
              <label>
                Name
                <input value={customName} onChange={(e) => setCustomName(e.target.value)} placeholder="e.g. Stripe" />
              </label>
              <label>
                Website <span className="hint">Optional. See Bar visits it for the logo, without your key.</span>
                <input
                  value={customBaseUrl}
                  onChange={(e) => setCustomBaseUrl(e.target.value)}
                  placeholder="e.g. stripe.com"
                  spellCheck={false}
                />
              </label>
            </>
          )}

          {keyHint[provider.id] && <p className="hint">{keyHint[provider.id]}</p>}
          {provider.keyUrl && (
            <button type="button" className="link top-up" onClick={() => openKeyPage(provider.id)} title="Opens in your browser">
              {provider.class === "P" ? "Get a plan or key" : "Get a key"} at {new URL(provider.keyUrl).host} ↗
            </button>
          )}

          <label>
            API key
            <input
              ref={keyRef}
              type="password"
              value={secret}
              onChange={(e) => {
                setSecret(e.target.value);
                setCheckError(null);
              }}
              spellCheck={false}
              autoCorrect="off"
              autoCapitalize="off"
              autoComplete="off"
              placeholder="Paste key"
            />
          </label>
          {needsAdmin && (
            <fieldset className="admin-box">
              <legend>Usage tracking — optional</legend>
              <p className="scope-warn">
                {provider.displayName} reports usage only to a <strong>{adminKeyName(provider.id)}</strong>, which can
                manage your whole {provider.id === "xai" ? "team" : "organization"}: members, API keys and billing. See Bar only reads costs with it, vaults it separately
                {isWindows && " behind Windows Hello (figures update while unlocked)"}, and never shows or copies it. Figures are the organization's spend, not this key's. Leave it empty to save the
                key without tracking; you can add one later.
              </p>
              <label>
                {adminKeyName(provider.id)[0].toUpperCase() + adminKeyName(provider.id).slice(1)}
                <input
                  type="password"
                  value={adminSecret}
                  onChange={(e) => {
                    setAdminSecret(e.target.value);
                    setCheckError(null);
                  }}
                  spellCheck={false}
                  autoCorrect="off"
                  autoCapitalize="off"
                  autoComplete="off"
                  placeholder={provider.id === "anthropic" ? "sk-ant-admin…" : provider.id === "openai" ? "sk-admin-…" : "Paste management key"}
                />
              </label>
              {usesBudget(provider.id) && (
                <label>
                Monthly budget, USD <span className="hint">(optional — "left" is budget minus this month's spend)</span>
                <input inputMode="decimal" value={budget} onChange={(e) => setBudget(e.target.value)} placeholder="e.g. 100" />
              </label>
              )}
            </fieldset>
          )}

          <label>
            Label
            <input
              value={label}
              maxLength={80}
              onChange={(e) => setLabel(e.target.value)}
              placeholder="e.g. OpenCode, laptop"
            />
          </label>

          {error && <p className="error" role="alert">{error}</p>}
          {checkError && (
            <div className="confirm" role="alert">
              <p>
                <strong>{provider.displayName} check failed.</strong> {checkError}
              </p>
              <p className="hint">Nothing was saved. Fix the key, or save it unchecked — it gets a warning dot until a refresh succeeds.</p>
              <div className="actions">
                <button type="button" className="btn ghost" onClick={() => save(null, true)} disabled={busy}>
                  Save without checking
                </button>
              </div>
            </div>
          )}

          <button className="btn primary" type="submit" disabled={busy || !secret || !label.trim() || (isCustom && !customName.trim())}>
            {busy ? (willCheck ? `Checking with ${provider.displayName}…` : "Encrypting…") : willCheck ? "Check and save" : "Save to vault"}
          </button>
          <p className="hint">
            {willCheck
              ? `${provider.id === "cloudflare" ? "A few calls" : "One call"} to ${provider.displayName} ${provider.id === "cloudflare" ? "confirm" : "confirms"} the ${needsAdmin ? "admin key and reads this month's costs" : provider.class === "P" ? "key and reads its limits" : provider.id === "cloudflare" ? "token and read what it may see" : "key and reads its balance"}. Then it's ${SEALED}; only the last 4 characters are shown.`
              : needsAdmin
                ? `${capital(SEALED)} before it touches disk. Without an admin key the row has no live figures; you can enter a balance by hand.`
                : isCustom
                  ? `${capital(SEALED)} before it touches disk. The key isn't sent anywhere. If the API has a balance, you can type it in later.`
                  : `${capital(SEALED)} before it touches disk. This provider has no billing API: enter balances by hand in the key's detail view.`}
          </p>
        </form>
      )}
    </div>
  );
}
