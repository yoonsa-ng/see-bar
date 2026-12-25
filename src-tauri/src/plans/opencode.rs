//! OpenCode spend. `opencode stats --json` adds up what OpenCode recorded on
//! this PC, with its own price estimate per model. That covers providers with
//! no billing API, such as Meta. It reads a local database: no network, no
//! model call.

use super::cli;
use super::{Reading, Spend, short};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// OpenCode often has several copies: npm, its own installer, and the one the
/// desktop app keeps per version. They share one database, which newer
/// versions migrate, so the newest copy is the one to ask.
#[cfg(windows)]
pub fn find() -> Option<PathBuf> {
    let found = cli::find("opencode", &[]);
    if cfg!(debug_assertions) && std::env::var_os("SEE_BAR_CLI_DIR").is_some() {
        return found;
    }
    let npm = cli::env_dir("APPDATA", r"npm\node_modules\@opencode\cli\bin\opencode.exe");
    let own = cli::env_dir("USERPROFILE", r".opencode\bin\opencode.exe");
    let desktop = cli::env_dir("APPDATA", "")
        .and_then(|d| std::fs::read_dir(d).ok())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains("opencode"))
        .filter_map(|e| cli::newest_in(Some(e.path().join("cli")), "opencode-cli.exe"));
    cli::newest([found.clone(), npm, own].into_iter().flatten().chain(desktop)).or(found)
}

#[cfg(not(windows))]
pub fn find() -> Option<PathBuf> {
    let app = |dir: Option<PathBuf>| dir.map(|d| d.join("OpenCode.app/Contents/MacOS/opencode-cli")).filter(|p| p.is_file());
    cli::find("opencode", &[cli::env_dir("HOME", ".opencode/bin")])
        .or_else(|| cli::find("opencode-cli", &[]))
        .or_else(|| app(Some("/Applications".into())))
        .or_else(|| app(cli::env_dir("HOME", "Applications")))
}

/// `--days` counts whole days before today, so 6 is a week with today in it.
const WEEK: &str = "6";
const MONTH: &str = "29";

pub fn ask(exe: &Path, timeout: Duration) -> Result<Reading, String> {
    let read = |days: &str| -> Result<Vec<(String, String, f64)>, String> {
        let args = ["stats", "--days", days, "--models", "--cost", "--json", "--limit", "200"];
        let o = cli::run(exe, &args, &[], timeout).map_err(|e| format!("OpenCode {e}."))?;
        parse(&o.out).ok_or_else(|| {
            if o.err.contains("--json") || o.err.to_ascii_lowercase().contains("unknown") || o.out.contains("Options:") {
                "This OpenCode version can't report its spend. Update OpenCode.".into()
            } else {
                format!("OpenCode: {}", short(o.last_error(), 160))
            }
        })
    };
    Ok(Reading { spend: Some(combine(&read(WEEK)?, &read(MONTH)?)), ..Default::default() })
}

/// (provider, model, cost) for each model entry.
fn parse(out: &str) -> Option<Vec<(String, String, f64)>> {
    let v: Value = serde_json::from_str(out.trim()).ok()?;
    // Absent when nothing ran in the window.
    v.get("cost")?;
    Some(
        v.get("models")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|m| {
                let id = |k: &str| m.pointer(k).and_then(Value::as_str).map(|s| short(s, 80));
                let cost = m.get("cost").and_then(Value::as_f64).filter(|c| c.is_finite() && *c >= 0.0)?;
                Some((id("/model/providerID")?, id("/model/id")?, cost))
            })
            .collect(),
    )
}

/// One entry per provider and model; OpenCode lists each reasoning level apart.
fn combine(week: &[(String, String, f64)], month: &[(String, String, f64)]) -> Vec<Spend> {
    let mut out: Vec<Spend> = Vec::new();
    for (rows, weekly) in [(month, false), (week, true)] {
        for (provider, model, cost) in rows {
            let i = out.iter().position(|s| s.provider == *provider && s.model == *model).unwrap_or_else(|| {
                out.push(Spend { provider: provider.clone(), model: model.clone(), days7: 0.0, days30: 0.0 });
                out.len() - 1
            });
            *(if weekly { &mut out[i].days7 } else { &mut out[i].days30 }) += cost;
        }
    }
    // Free and local models cost nothing: leave them out.
    out.retain(|s| s.days30 > 0.0 || s.days7 > 0.0);
    out.sort_by(|a, b| b.days30.total_cmp(&a.days30));
    out.truncate(50);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Shape recorded from OpenCode 2.6.4, trimmed; figures made up.
    const MONTH_OUT: &str = r#"{"range":{"from":1,"to":2},"sessions":18,"tokens":{"input":1},"cost":13.5,"models":[
      {"model":{"id":"muse-spark-1.3","providerID":"meta","variant":"high"},"steps":8,"tokens":{},"cost":1.25},
      {"model":{"id":"deepseek-v4-pro","providerID":"deepseek","variant":"high"},"steps":3,"tokens":{},"cost":5.25},
      {"model":{"id":"muse-spark-1.3","providerID":"meta","variant":"max"},"steps":2,"tokens":{},"cost":0.75},
      {"model":{"id":"muse-wonder-1.0","providerID":"meta"},"steps":2,"tokens":{},"cost":6.25},
      {"model":{"id":"big-pickle","providerID":"opencode"},"steps":2,"tokens":{},"cost":0}]}"#;

    #[test]
    fn adds_up_per_model_and_drops_free_ones() {
        let week = r#"{"cost":0.5,"models":[{"model":{"id":"muse-spark-1.3","providerID":"meta"},"cost":0.5}]}"#;
        let s = combine(&parse(week).unwrap(), &parse(MONTH_OUT).unwrap());
        assert_eq!(s.len(), 3);
        assert_eq!((s[0].model.as_str(), s[0].days30, s[0].days7), ("muse-wonder-1.0", 6.25, 0.0));
        assert_eq!((s[2].model.as_str(), s[2].days30, s[2].days7), ("muse-spark-1.3", 2.0, 0.5));
        let meta: f64 = s.iter().filter(|s| s.provider == "meta").map(|s| s.days30).sum();
        assert_eq!(meta, 8.25);
    }

    #[test]
    fn an_unused_week_is_zero_and_help_text_is_an_error() {
        assert_eq!(parse(r#"{"sessions":0,"cost":0,"models":[]}"#).unwrap(), vec![]);
        assert!(combine(&[], &[]).is_empty());
        assert!(parse("opencode stats\n\nOptions:").is_none());
        assert!(parse("{}").is_none());
    }

    #[test]
    fn asks_for_a_week_and_a_month() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("29.json"), MONTH_OUT).unwrap();
        std::fs::write(dir.path().join("6.json"), r#"{"cost":0,"models":[]}"#).unwrap();
        let exe = cli::script(
            dir.path(),
            "opencode",
            r#"if "%1 %2"=="stats --days" type "%~dp0%3.json""#,
            r#"[ "$1 $2" = "stats --days" ] && cat "$(dirname "$0")/$3.json""#,
        );
        let s = ask(&exe, Duration::from_secs(20)).unwrap().spend.unwrap();
        assert_eq!(s.iter().map(|s| s.days30).sum::<f64>(), 13.5);
        assert_eq!(s.iter().map(|s| s.days7).sum::<f64>(), 0.0);
        let exe = cli::script(
            dir.path(),
            "old",
            "echo Unknown argument: json 1>&2\r\nexit /b 1",
            "echo Unknown argument: json >&2; exit 1",
        );
        assert!(ask(&exe, Duration::from_secs(20)).unwrap_err().contains("Update OpenCode"));
    }
}
