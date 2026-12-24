// Refreshes src-tauri/src/gateway/prices.json, the list prices API Relay uses to
// estimate what a reply cost when the provider doesn't say. From models.dev (MIT).
// Run: node scripts/prices.mjs
import fs from "node:fs";

// See Bar's provider id -> models.dev's. AI/ML API and OpenRouter report each reply's cost themselves.
const providers = {
  openai: "openai", anthropic: "anthropic", deepseek: "deepseek", xai: "xai", meta: "meta", google: "google", mistral: "mistral",
  groq: "groq", together: "togetherai", fireworks: "fireworks-ai", perplexity: "perplexity", cohere: "cohere",
};
const all = await (await fetch("https://models.dev/api.json")).json();
const price = (c) => ({ in: c.input, out: c.output, ...(c.cache_read != null && { read: c.cache_read }), ...(c.cache_write != null && { write: c.cache_write }) });
const out = {};
for (const [id, theirs] of Object.entries(providers)) {
  out[id] = {};
  for (const [model, m] of Object.entries(all[theirs].models).sort(([a], [b]) => (a < b ? -1 : 1))) {
    if (m.cost?.input == null || m.cost?.output == null) continue;
    const long = m.cost.tiers?.find((t) => t.tier?.type === "context");
    out[id][model] = { ...price(m.cost), ...(long && { over: long.tier.size, long: price(long) }) };
  }
}
// One model a line, so a refresh reads well in a diff.
const lines = Object.entries(out).map(([id, models]) =>
  `  ${JSON.stringify(id)}: {\n${Object.entries(models).map(([m, p]) => `    ${JSON.stringify(m)}: ${JSON.stringify(p)}`).join(",\n")}\n  }`);
fs.writeFileSync(new URL("../src-tauri/src/gateway/prices.json", import.meta.url), `{\n${lines.join(",\n")}\n}\n`);
console.log(Object.entries(out).map(([id, m]) => `${id} ${Object.keys(m).length}`).join(", "));
