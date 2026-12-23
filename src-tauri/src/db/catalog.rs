//! Shipped provider catalog. Shipped defaults, not user data: synced
//! into the `providers` table on every start so updates reach existing vaults.

use rusqlite::{Connection, params};
use serde::Serialize;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Provider {
    pub id: &'static str,
    pub display_name: &'static str,
    /// What the provider's API honestly supports.
    pub class: &'static str,
    pub base_url: Option<&'static str>,
    pub needs_admin_key: bool,
}

pub const CUSTOM: &str = "custom";

pub const CATALOG: &[Provider] = &[
    p("aimlapi", "AI/ML API", "A", Some("https://api.aimlapi.com"), false),
    p("openrouter", "OpenRouter", "A", Some("https://openrouter.ai/api"), false),
    p("deepseek", "DeepSeek", "B", Some("https://api.deepseek.com"), false),
    p("openai", "OpenAI", "A*", Some("https://api.openai.com"), true),
    p("anthropic", "Anthropic", "A*", Some("https://api.anthropic.com"), true),
    p("xai", "xAI", "A*", Some("https://api.x.ai"), true),
    p("elevenlabs", "ElevenLabs", "B", Some("https://api.elevenlabs.io"), false),
    p("cloudflare", "Cloudflare", "A", Some("https://api.cloudflare.com"), false),
    p("opencode-go", "OpenCode Go", "P", Some("https://opencode.ai/inference/go"), false),
    p("minimax", "MiniMax plan", "P", Some("https://api.minimax.io"), false),
    p("meta", "Meta — Muse (Model API)", "C", Some("https://api.meta.ai"), false),
    p("google", "Google (Gemini)", "C", Some("https://generativelanguage.googleapis.com"), false),
    p("mistral", "Mistral", "C", Some("https://api.mistral.ai"), false),
    p("groq", "Groq", "C", Some("https://api.groq.com"), false),
    p("together", "Together", "C", Some("https://api.together.ai"), false),
    p("fireworks", "Fireworks", "C", Some("https://api.fireworks.ai"), false),
    p("perplexity", "Perplexity", "C", Some("https://api.perplexity.ai"), false),
    p("cohere", "Cohere", "C", Some("https://api.cohere.com"), false),
    p(CUSTOM, "Any other API", "C", None, false),
];

const fn p(
    id: &'static str,
    display_name: &'static str,
    class: &'static str,
    base_url: Option<&'static str>,
    needs_admin_key: bool,
) -> Provider {
    Provider { id, display_name, class, base_url, needs_admin_key }
}

pub fn find(id: &str) -> Option<&'static Provider> {
    CATALOG.iter().find(|p| p.id == id)
}

pub fn sync(conn: &Connection) -> rusqlite::Result<()> {
    let mut stmt = conn.prepare(
        "INSERT INTO providers (id, display_name, class, base_url, needs_admin_key, catalog_order)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(id) DO UPDATE SET
             display_name = excluded.display_name,
             class = excluded.class,
             base_url = excluded.base_url,
             needs_admin_key = excluded.needs_admin_key,
             catalog_order = excluded.catalog_order",
    )?;
    for (i, p) in CATALOG.iter().enumerate() {
        stmt.execute(params![p.id, p.display_name, p.class, p.base_url, p.needs_admin_key, i as i64])?;
    }
    Ok(())
}
