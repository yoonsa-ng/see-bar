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

/// The provider's OpenAI-style chat API, for API Relay. None for keys that
/// don't chat, and for plan keys: those are sold for the provider's own tools.
pub fn chat_base(id: &str) -> Option<&'static str> {
    Some(match id {
        "aimlapi" => "https://api.aimlapi.com/v1",
        "openrouter" => "https://openrouter.ai/api/v1",
        "deepseek" => "https://api.deepseek.com/v1",
        "openai" => "https://api.openai.com/v1",
        "anthropic" => "https://api.anthropic.com/v1",
        "xai" => "https://api.x.ai/v1",
        "meta" => "https://api.meta.ai/v1",
        "google" => "https://generativelanguage.googleapis.com/v1beta/openai",
        "mistral" => "https://api.mistral.ai/v1",
        "groq" => "https://api.groq.com/openai/v1",
        "together" => "https://api.together.ai/v1",
        "fireworks" => "https://api.fireworks.ai/inference/v1",
        "perplexity" => "https://api.perplexity.ai",
        "cohere" => "https://api.cohere.com/compatibility/v1",
        _ => return None,
    })
}

/// Where the user tops up or manages the plan, opened in their own browser.
pub fn billing_url(id: &str) -> Option<&'static str> {
    Some(match id {
        "aimlapi" => "https://aimlapi.com/app/billing",
        "openrouter" => "https://openrouter.ai/settings/credits",
        "deepseek" => "https://platform.deepseek.com/top_up",
        "openai" => "https://platform.openai.com/settings/organization/billing/overview",
        "anthropic" => "https://platform.claude.com/settings/billing",
        "xai" => "https://console.x.ai/team/default/billing",
        "elevenlabs" => "https://elevenlabs.io/app/subscription",
        "cloudflare" => "https://dash.cloudflare.com/?to=/:account/billing",
        "opencode-go" => "https://opencode.ai/console/go",
        "minimax" => "https://platform.minimax.io/console/plan",
        // Its docs name no billing page: the dashboard.
        "meta" => "https://dev.meta.ai/",
        "google" => "https://aistudio.google.com/billing",
        "mistral" => "https://admin.mistral.ai/organization/billing",
        "groq" => "https://console.groq.com/settings/billing",
        "together" => "https://api.together.ai/settings/organization/~current/billing",
        "fireworks" => "https://app.fireworks.ai/account/billing",
        "perplexity" => "https://console.perplexity.ai/project/billing",
        "cohere" => "https://dashboard.cohere.com/billing",
        _ => return None,
    })
}

/// Where the user gets a key, or the plan it belongs to. Opened in their own browser.
pub fn key_url(id: &str) -> Option<&'static str> {
    Some(match id {
        "aimlapi" => "https://aimlapi.com/app/keys",
        "openrouter" => "https://openrouter.ai/settings/keys",
        "deepseek" => "https://platform.deepseek.com/api_keys",
        "openai" => "https://platform.openai.com/api-keys",
        "anthropic" => "https://platform.claude.com/settings/keys",
        "xai" => "https://console.x.ai/team/default/api-keys",
        "elevenlabs" => "https://elevenlabs.io/app/api/api-keys",
        "cloudflare" => "https://dash.cloudflare.com/?to=/:account/settings/profile/api-tokens",
        // Shows the plans, and the keys once signed in.
        "opencode-go" => "https://opencode.ai/console/go",
        "minimax" => "https://platform.minimax.io/console/plan",
        // Its docs name no key page: the dashboard.
        "meta" => "https://dev.meta.ai/",
        "google" => "https://aistudio.google.com/api-keys",
        "mistral" => "https://admin.mistral.ai/organization/api-keys",
        "groq" => "https://console.groq.com/keys",
        "together" => "https://api.together.ai/settings/projects/~current/api-keys",
        "fireworks" => "https://app.fireworks.ai/settings/users/api-keys",
        "perplexity" => "https://console.perplexity.ai/project/keys",
        "cohere" => "https://dashboard.cohere.com/api-keys",
        _ => return None,
    })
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_provider_has_a_billing_and_a_key_page() {
        for page in [billing_url, key_url] {
            for p in CATALOG.iter().filter(|p| p.id != CUSTOM) {
                let url = page(p.id).unwrap_or_else(|| panic!("{} has none", p.id));
                assert!(crate::logo::website(url).is_some_and(|u| u.scheme() == "https"), "{url}");
            }
            assert!(page(CUSTOM).is_none());
        }
    }
}
