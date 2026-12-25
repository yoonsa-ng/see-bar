//! "Is it you?" on Linux: polkit asks for the login password or a fingerprint.
//!
//! The .deb and .rpm install a polkit action of our own (`linux/*.policy`).
//! An AppImage can't, so there `pkexec` runs a program that does nothing, and
//! polkit asks before that. Only a clear yes counts: everything else, a polkit
//! that is missing or silent included, leaves the vault locked.
//!
//! polkit accepts a prompt text from system services only, so the wording is in
//! the policy file and the `message` given here goes unused.

use crate::error::{AppError, AppResult};
use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::time::Duration;
use zbus::zvariant::Value;

const ACTION: &str = "ng.yoonsa.seebar.unlock";
const ALLOW_USER_INTERACTION: u32 = 1;

#[derive(Debug, Clone, PartialEq)]
enum Outcome {
    Verified,
    Cancelled,
    /// The desktop has nothing running that can show the prompt.
    NoAgent,
    /// Also a cancel, from prompts that don't say it was one.
    Refused,
    NoPolkit,
    NoPkexec,
    Failed(String),
}

impl Outcome {
    fn result(self) -> AppResult<()> {
        let why = match self {
            Self::Verified => return Ok(()),
            Self::Cancelled => "Verification cancelled.".into(),
            Self::NoAgent => {
                "Nothing on this desktop can ask for your password. Start a polkit authentication agent, then try again.".into()
            }
            Self::Refused => "It wasn't confirmed that it's you, so See Bar stays locked.".into(),
            Self::NoPolkit => "See Bar needs polkit to check that it's you. Install polkit, then try again.".into(),
            Self::NoPkexec => {
                "See Bar needs pkexec to check that it's you. Install pkexec, or use the .deb or .rpm version of See Bar.".into()
            }
            Self::Failed(e) => format!("Checking that it's you failed ({e}). Try again."),
        };
        Err(AppError::Invalid(why))
    }
}

/// Blocks until the prompt is answered; call it on a worker thread.
pub fn verify(_hwnd: isize, _message: &str) -> AppResult<()> {
    match tauri::async_runtime::block_on(ask_polkit()) {
        Ok(Some(outcome)) => outcome,
        Ok(None) => ask_pkexec(),
        Err(e) => from_error(&e),
    }
    .result()
}

/// The real system bus, at its fixed place. `DBUS_SYSTEM_BUS_ADDRESS` could
/// name a fake one, with a fake polkit that says yes to everything.
pub async fn system_bus() -> zbus::Result<zbus::Connection> {
    zbus::connection::Builder::address("unix:path=/run/dbus/system_bus_socket")?.build().await
}

async fn authority<B>(bus: &zbus::Connection, method: &str, body: &B) -> zbus::Result<zbus::Message>
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
{
    let name = "org.freedesktop.PolicyKit1";
    bus.call_method(Some(name), "/org/freedesktop/PolicyKit1/Authority", Some("org.freedesktop.PolicyKit1.Authority"), method, body)
        .await
}

/// `None`: our action isn't installed.
async fn ask_polkit() -> zbus::Result<Option<Outcome>> {
    // Only the prompt may take its time; a polkit that hangs may not.
    let quick = async {
        let bus = system_bus().await?;
        let known = is_registered(&authority(&bus, "EnumerateActions", &("",)).await?)?;
        zbus::Result::Ok((bus, known))
    };
    let Ok(ready) = tokio::time::timeout(Duration::from_secs(20), quick).await else {
        return Ok(Some(Outcome::Failed("polkit doesn't answer".into())));
    };
    let (bus, known) = ready?;
    if !known {
        return Ok(None);
    }
    let Some(started) = std::fs::read_to_string("/proc/self/stat").ok().and_then(|s| start_time(&s)) else {
        return Ok(Some(Outcome::Failed("/proc can't be read".into())));
    };
    // The start time keeps the answer from going to a later process with the same number.
    let who: HashMap<&str, Value> = HashMap::from([
        ("pid", Value::U32(std::process::id())),
        ("start-time", Value::U64(started)),
        ("uid", Value::I32(unsafe { libc::getuid() } as i32)),
    ]);
    let details: HashMap<&str, &str> = HashMap::new();
    let reply =
        authority(&bus, "CheckAuthorization", &(("unix-process", who), ACTION, details, ALLOW_USER_INTERACTION, "")).await?;
    Ok(Some(from_polkit(&reply)?))
}

/// Whether polkit's list of actions has ours.
fn is_registered(reply: &zbus::Message) -> zbus::Result<bool> {
    // Id, description, message, vendor, its address, icon; for any, inactive
    // and active sessions; annotations.
    type Action = (String, String, String, String, String, String, u32, u32, u32, HashMap<String, String>);
    let all: Vec<Action> = reply.body().deserialize()?;
    Ok(all.iter().any(|a| a.0 == ACTION))
}

/// What `CheckAuthorization` answered.
fn from_polkit(reply: &zbus::Message) -> zbus::Result<Outcome> {
    let (authorized, challenge, details): (bool, bool, HashMap<String, String>) = reply.body().deserialize()?;
    Ok(match (authorized, challenge) {
        (true, false) => Outcome::Verified,
        // "Yes, once you have asked": nobody has been asked yet.
        (_, true) => Outcome::NoAgent,
        _ if details.get("polkit.dismissed").is_some_and(|v| !v.is_empty()) => Outcome::Cancelled,
        _ => Outcome::Refused,
    })
}

fn from_error(e: &zbus::Error) -> Outcome {
    match e {
        zbus::Error::MethodError(name, _, _) => from_error_name(name.as_str()),
        // No system bus: no polkit either.
        zbus::Error::Connection(..) | zbus::Error::InputOutput(_) => Outcome::NoPolkit,
        _ => Outcome::Failed("polkit gave no clear answer".into()),
    }
}

fn from_error_name(name: &str) -> Outcome {
    match name {
        "org.freedesktop.PolicyKit1.Error.Cancelled" => Outcome::Cancelled,
        "org.freedesktop.PolicyKit1.Error.NotAuthorized" => Outcome::Refused,
        "org.freedesktop.DBus.Error.ServiceUnknown" | "org.freedesktop.DBus.Error.NameHasNoOwner" => Outcome::NoPolkit,
        // It is installed badly or can't be started.
        n if n.starts_with("org.freedesktop.DBus.Error.Spawn") => Outcome::NoPolkit,
        n => Outcome::Failed(n.rsplit('.').next().unwrap_or(n).into()),
    }
}

/// Runs `true` through pkexec, which asks for a password first.
fn ask_pkexec() -> Outcome {
    // System folders only: a `pkexec` found through PATH could be anyone's.
    let trusted = |places: &[&'static str], setuid: bool| places.iter().copied().find(|p| is_systems_own(p, setuid));
    let Some(pkexec) = trusted(&["/usr/bin/pkexec", "/bin/pkexec", "/run/wrappers/bin/pkexec"], true) else {
        return Outcome::NoPkexec;
    };
    let Some(nothing) = trusted(&["/usr/bin/true", "/bin/true", "/run/current-system/sw/bin/true"], false) else {
        return Outcome::NoPkexec;
    };
    let out = Command::new(pkexec)
        // Its own prompt would ask in a terminal nobody sees.
        .args(["--disable-internal-agent", nothing])
        .env_clear()
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output();
    match out {
        Ok(o) => from_pkexec(o.status.code(), &String::from_utf8_lossy(&o.stderr)),
        Err(_) => Outcome::NoPkexec,
    }
}

/// A program only root can change; `setuid` when it must run as root.
fn is_systems_own(path: &str, setuid: bool) -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).is_ok_and(|m| {
        m.is_file() && m.uid() == 0 && m.mode() & 0o022 == 0 && (!setuid || m.mode() & 0o4000 != 0)
    })
}

fn from_pkexec(code: Option<i32>, stderr: &str) -> Outcome {
    match code {
        Some(0) => Outcome::Verified,
        Some(126) => Outcome::Cancelled,
        _ if stderr.contains("No authentication agent") => Outcome::NoAgent,
        _ => Outcome::Refused,
    }
}

/// Field 22 of `/proc/self/stat`. The program's name comes second, in brackets,
/// and may hold spaces and brackets itself, so counting starts after the last one.
fn start_time(stat: &str) -> Option<u64> {
    stat.rsplit_once(')')?.1.split_whitespace().nth(19)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply<B: serde::Serialize + zbus::zvariant::DynamicType>(body: &B) -> zbus::Message {
        zbus::Message::signal("/a", "a.b", "C").unwrap().build(body).unwrap()
    }

    fn polkit(authorized: bool, challenge: bool, details: &[(&str, &str)]) -> Outcome {
        let details: HashMap<&str, &str> = details.iter().copied().collect();
        from_polkit(&reply(&((authorized, challenge, details),))).unwrap()
    }

    #[test]
    fn only_a_clear_yes_from_polkit_counts() {
        assert_eq!(polkit(true, false, &[]), Outcome::Verified);
        assert_eq!(polkit(false, true, &[("polkit.result", "auth_self")]), Outcome::NoAgent);
        assert_eq!(polkit(true, true, &[]), Outcome::NoAgent, "contradicts itself");
        assert_eq!(polkit(false, false, &[("polkit.dismissed", "true")]), Outcome::Cancelled);
        assert_eq!(polkit(false, false, &[]), Outcome::Refused);
        assert!(from_polkit(&reply(&(true,))).is_err(), "not the answer we asked for");
    }

    #[test]
    fn only_exit_code_0_from_pkexec_counts() {
        assert_eq!(from_pkexec(Some(0), ""), Outcome::Verified);
        assert_eq!(from_pkexec(Some(126), "Request dismissed"), Outcome::Cancelled);
        let no_agent = "Error executing command as another user: No authentication agent found.";
        assert_eq!(from_pkexec(Some(127), no_agent), Outcome::NoAgent);
        assert_eq!(from_pkexec(Some(127), "Error executing command as another user: Not authorized"), Outcome::Refused);
        assert_eq!(from_pkexec(Some(1), ""), Outcome::Refused);
        assert_eq!(from_pkexec(None, ""), Outcome::Refused, "killed");
    }

    #[test]
    fn errors_never_verify() {
        assert_eq!(from_error_name("org.freedesktop.DBus.Error.ServiceUnknown"), Outcome::NoPolkit);
        assert_eq!(from_error_name("org.freedesktop.DBus.Error.Spawn.ServiceNotFound"), Outcome::NoPolkit);
        assert_eq!(from_error_name("org.freedesktop.PolicyKit1.Error.Cancelled"), Outcome::Cancelled);
        assert_eq!(from_error_name("org.freedesktop.PolicyKit1.Error.Failed"), Outcome::Failed("Failed".into()));
        for o in [Outcome::NoAgent, Outcome::Refused, Outcome::NoPolkit, Outcome::NoPkexec, Outcome::Failed("x".into())] {
            assert!(o.result().is_err());
        }
        assert_eq!(Outcome::Cancelled.result().unwrap_err().to_string(), "Verification cancelled.");
    }

    #[test]
    fn finds_our_action_in_the_list() {
        let action = |id: &str| {
            let s = String::new;
            (id.to_string(), s(), s(), s(), s(), s(), 0u32, 0u32, 1u32, HashMap::<String, String>::new())
        };
        assert!(is_registered(&reply(&(vec![action("a.b"), action(ACTION)],))).unwrap());
        assert!(!is_registered(&reply(&(vec![action("a.b"), action("ng.yoonsa.seebar.unlock2")],))).unwrap());
    }

    #[test]
    fn start_time_survives_odd_names() {
        let rest = "S 1 2 2 0 -1 4194560 100 0 0 0 1 2 0 0 20 0 9 0 987654 1000 200 18446744073709551615";
        for name in ["see-bar", "See Bar", "a) R 7 (b", "((x))", ""] {
            assert_eq!(start_time(&format!("4242 ({name}) {rest}")), Some(987654), "{name}");
        }
        assert_eq!(start_time("4242 (see-bar) S 1 2"), None);
        assert_eq!(start_time(""), None);
    }

    /// With nobody at the PC, polkit has to say no. CI runs it as a normal user.
    #[test]
    #[ignore = "needs a running polkit and nobody to answer its prompt"]
    fn nobody_there_means_no() {
        let answer = verify(0, "");
        println!("{answer:?}");
        assert!(answer.is_err());
    }

    /// polkit always trusts root, which shows that a yes is read as one.
    #[test]
    #[ignore = "needs a running polkit, the installed policy, and root"]
    fn root_is_let_through() {
        assert_eq!(unsafe { libc::getuid() }, 0, "run this one with sudo");
        verify(0, "").unwrap();
    }
}
