//! Debug builds only: puts obviously fake keys into the vault, or (`--clear`)
//! takes them out. Used by `cargo run --example seed_fake_keys`, and by the app
//! itself as `see-bar --seed-fake-keys`: a Mac's Keychain gives the vault's key
//! only to the program that made it.

use crate::db::{self, keys};
use crate::vault::SecretKey;

const FAKES: &[(&str, &str, &str)] = &[
    ("openrouter", "FAKE — OpenCode", "sk-or-v1-FAKE-TEST-0000000000003f9a"),
    ("aimlapi", "FAKE — AI/ML main", "aiml-FAKE-TEST-00000000000000b21c"),
    ("deepseek", "FAKE — DeepSeek credits", "sk-FAKE-TEST-deepseek-0000000077e1"),
    ("openai", "FAKE — OpenAI org", "sk-proj-FAKE-TEST-00000000000000a0a1"),
    ("anthropic", "FAKE — Anthropic org", "sk-ant-api03-FAKE-TEST-000000000c1a"),
    ("elevenlabs", "FAKE — ElevenLabs voice", "sk_FAKE-TEST-elevenlabs-00000000e1a5"),
];

/// Admin keys for the A* rows, also fake.
const FAKE_ADMIN: &[(&str, &str)] = &[
    ("openai", "sk-admin-FAKE-TEST-0000000000000ad01"),
    ("anthropic", "sk-ant-admin01-FAKE-TEST-0000000ad02"),
];

pub fn main() {
    let path = db::data_dir().unwrap().join("vault.db");
    let conn = db::open(&path).unwrap();
    if std::env::args().any(|a| a == "--clear") {
        for row in keys::list(&conn).unwrap() {
            if row.label.starts_with("FAKE") {
                keys::remove(&conn, row.id).unwrap();
                println!("removed {}", row.label);
            }
        }
        return;
    }
    for (provider, label, secret) in FAKES {
        let row = keys::insert(
            &conn,
            keys::NewKey {
                provider_id: provider.to_string(),
                label: label.to_string(),
                secret: SecretKey::new(secret.to_string()),
                custom_name: None,
                custom_base_url: None,
            },
        )
        .unwrap();
        println!("added {} ({}) •••• {}", row.label, row.provider_name, row.last4);
        if let Some((_, admin)) = FAKE_ADMIN.iter().find(|(p, _)| p == provider) {
            let row = keys::set_admin(&conn, row.id, SecretKey::new(admin.to_string())).unwrap();
            println!("  admin key •••• {}", row.admin_last4.unwrap_or_default());
        }
    }
}
