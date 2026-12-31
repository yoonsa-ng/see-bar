//! Finding and running the tools' own command-line programs. See Bar runs
//! them unmodified, without a window, and reads only what they print.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

const MAX_OUTPUT: u64 = 4 << 20;

// ---- Finding ----------------------------------------------------------------

pub fn env_dir(var: &str, rest: &str) -> Option<PathBuf> {
    std::env::var_os(var).filter(|d| !d.is_empty()).map(|d| PathBuf::from(d).join(rest))
}

/// Debug builds only: `SEE_BAR_CLI_DIR` is the one folder searched, so a dev
/// panel can run stand-ins instead of the real tools.
fn dev_dir() -> Option<PathBuf> {
    if !cfg!(debug_assertions) {
        return None;
    }
    std::env::var_os("SEE_BAR_CLI_DIR").map(PathBuf::from)
}

/// What a program's file is called: `name.exe` or the npm shim `name.cmd` on Windows.
#[cfg(windows)]
const EXTENSIONS: &[&str] = &[".exe", ".cmd"];
#[cfg(not(windows))]
const EXTENSIONS: &[&str] = &[""];

/// Where installers and package managers put programs. An app opened from the
/// desktop doesn't get the PATH a terminal has, so these are searched too.
#[cfg(windows)]
fn usual() -> Vec<PathBuf> {
    Vec::new()
}

#[cfg(not(windows))]
fn usual() -> Vec<PathBuf> {
    let home = |rest| env_dir("HOME", rest);
    let near = [home(".local/bin"), home(".npm-global/bin"), home(".bun/bin"), home(".volta/bin"), home("Library/pnpm"), home(".local/share/pnpm")];
    let system = ["/opt/homebrew/bin", "/usr/local/bin", "/home/linuxbrew/.linuxbrew/bin", "/snap/bin", "/usr/bin", "/bin"];
    // Node from nvm lives in one folder per version.
    let nvm = newest_in(home(".nvm/versions/node"), "bin/node").and_then(|n| Some(n.parent()?.to_path_buf()));
    near.into_iter().flatten().chain(nvm).chain(system.map(PathBuf::from)).filter(|d| d.is_absolute()).collect()
}

/// Lets a program from outside run as the user's own would: an AppImage
/// points its own process at the libraries inside it, which others trip over.
pub fn outside(cmd: &mut Command) {
    let Some(inside) = std::env::var_os("APPDIR").filter(|d| cfg!(target_os = "linux") && !d.is_empty()) else { return };
    for (name, value) in std::env::vars_os() {
        let parts: Vec<_> = std::env::split_paths(&value).collect();
        let kept: Vec<_> = parts.iter().filter(|p| !p.starts_with(&inside)).collect();
        if kept.len() == parts.len() {
            continue;
        }
        match std::env::join_paths(kept) {
            Ok(v) if !v.is_empty() => cmd.env(name, v),
            _ => cmd.env_remove(name),
        };
    }
    for ours in ["GDK_BACKEND", "GTK_THEME", "APPIMAGE", "ARGV0"] {
        cmd.env_remove(ours);
    }
}

/// The program `name`: in `known` folders, then on PATH, then in the usual ones.
pub fn find(name: &str, known: &[Option<PathBuf>]) -> Option<PathBuf> {
    let in_dir = |d: PathBuf| EXTENSIONS.iter().map(|e| d.join(format!("{name}{e}"))).find(|p| p.is_file());
    if let Some(dir) = dev_dir() {
        return in_dir(dir);
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    // Never a relative entry: it would depend on the current folder.
    let path = std::env::split_paths(&path).filter(|d| d.is_absolute());
    known.iter().flatten().cloned().chain(path).chain(usual()).find_map(in_dir)
}

/// Newest `file` in the subfolders of `dir` (apps that keep their CLI in one
/// folder per version).
pub fn newest_in(dir: Option<PathBuf>, file: &str) -> Option<PathBuf> {
    if dev_dir().is_some() {
        return None;
    }
    let found = std::fs::read_dir(dir?).ok()?.flatten().map(|e| e.path().join(file));
    newest(found)
}

pub fn newest(files: impl Iterator<Item = PathBuf>) -> Option<PathBuf> {
    files
        .filter_map(|p| Some((std::fs::metadata(&p).ok().filter(|m| m.is_file())?.modified().ok()?, p)))
        .max_by_key(|(t, _)| *t)
        .map(|(_, p)| p)
}

/// `file` inside the Store app of this package family. Its folder is named
/// after the version, so Windows is asked where it is each time.
#[cfg(windows)]
pub fn in_store_app(family: &str, file: &str) -> Option<PathBuf> {
    if dev_dir().is_some() {
        return None;
    }
    newest(store_folders(family).into_iter().map(|d| d.join(file)))
}

/// Where the installed packages of this family are, for this user.
#[cfg(windows)]
fn store_folders(family: &str) -> Vec<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::Storage::Packaging::Appx::{GetPackagePathByFullName, GetPackagesByPackageFamily};
    use windows::core::{HSTRING, PCWSTR, PWSTR};

    let family = HSTRING::from(family);
    let (mut count, mut chars) = (0u32, 0u32);
    // The first call says how much room the names need; 0 names means not installed.
    let _ = unsafe { GetPackagesByPackageFamily(&family, &mut count, None, &mut chars, None) };
    if count == 0 {
        return Vec::new();
    }
    let mut names = vec![PWSTR::null(); count as usize];
    let mut text = vec![0u16; chars as usize];
    let got = unsafe {
        GetPackagesByPackageFamily(&family, &mut count, Some(names.as_mut_ptr()), &mut chars, Some(PWSTR(text.as_mut_ptr())))
    };
    if got != ERROR_SUCCESS {
        return Vec::new();
    }
    names
        .into_iter()
        .take(count as usize)
        .filter_map(|name| {
            let name = PCWSTR(name.0);
            let mut len = 0u32;
            let _ = unsafe { GetPackagePathByFullName(name, &mut len, None) };
            let mut path = vec![0u16; len as usize];
            let got = unsafe { GetPackagePathByFullName(name, &mut len, Some(PWSTR(path.as_mut_ptr()))) };
            // The length counts the closing zero.
            (got == ERROR_SUCCESS && len > 1).then(|| std::ffi::OsString::from_wide(&path[..len as usize - 1]).into())
        })
        .collect()
}

// ---- Running ----------------------------------------------------------------

/// Everything the program starts ends with this value: npm shims run the real
/// tool as a grandchild, which killing the shim alone would leave behind.
#[cfg(windows)]
struct Job(windows::Win32::Foundation::HANDLE);

#[cfg(windows)]
impl Job {
    fn around(child: &Child) -> Option<Job> {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::System::JobObjects::*;
        unsafe {
            let job = Job(CreateJobObjectW(None, None).ok()?);
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                std::ptr::from_ref(&info).cast(),
                size_of_val(&info) as u32,
            )
            .ok()?;
            AssignProcessToJobObject(job.0, HANDLE(child.as_raw_handle())).ok()?;
            Some(job)
        }
    }
}

#[cfg(windows)]
impl Drop for Job {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

struct Running {
    child: Child,
    #[cfg(windows)]
    job: Option<Job>,
}

impl Running {
    fn start(exe: &Path, args: &[&str], envs: &[(&str, &str)], stdin: Stdio) -> Result<Running, String> {
        let mut cmd = Command::new(exe);
        outside(&mut cmd);
        // npm's shims look for node on PATH.
        #[cfg(unix)]
        {
            let path = std::env::var_os("PATH").unwrap_or_default();
            let near = exe.parent().map(Path::to_path_buf);
            if let Ok(all) = std::env::join_paths(std::env::split_paths(&path).chain(near).chain(usual())) {
                cmd.env("PATH", all);
            }
            // Its own group, so everything it starts can be ended with it.
            std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        }
        cmd.args(args).envs(envs.iter().copied()).stdin(stdin).stdout(Stdio::piped()).stderr(Stdio::piped());
        // Its own folder, so no project of the user's is treated as a workspace.
        if let Some(dir) = exe.parent() {
            cmd.current_dir(dir);
        }
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000); // CREATE_NO_WINDOW
        let child = cmd.spawn().map_err(|e| format!("couldn't be started: {e}"))?;
        #[cfg(windows)]
        let job = Job::around(&child);
        Ok(Running {
            child,
            #[cfg(windows)]
            job,
        })
    }

    #[cfg(windows)]
    fn has_ended(&mut self) -> std::io::Result<bool> {
        self.child.try_wait().map(|s| s.is_some())
    }

    /// Looks without collecting the exit: until that is done, its number (and
    /// so its group's) can't go to another program, and `drop` ends the right one.
    #[cfg(unix)]
    fn has_ended(&mut self) -> std::io::Result<bool> {
        // SAFETY: plain call; `info` is zeroed, which is how "not yet" reads.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let how = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
        match unsafe { libc::waitid(libc::P_PID, self.child.id() as libc::id_t, &mut info, how) } {
            0 => Ok(info.si_signo != 0),
            _ => Err(std::io::Error::last_os_error()),
        }
    }

    /// True once it has ended by itself.
    fn ended_by(&mut self, deadline: Instant) -> bool {
        loop {
            match self.has_ended() {
                Ok(true) => return true,
                Ok(false) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
                _ => return false,
            }
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        #[cfg(windows)]
        drop(self.job.take());
        // SAFETY: the group is this child's own (see `start`), and it isn't collected yet.
        #[cfg(unix)]
        unsafe {
            libc::kill(-(self.child.id() as libc::pid_t), libc::SIGKILL);
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Reads a pipe on a thread, so a full one can't stall the program.
fn drain(p: Option<impl Read + Send + 'static>) -> Receiver<String> {
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(p) = p {
            let _ = p.take(MAX_OUTPUT).read_to_end(&mut buf);
        }
        let _ = tx.send(String::from_utf8_lossy(&buf).into_owned());
    });
    rx
}

pub struct Output {
    pub out: String,
    pub err: String,
}

impl Output {
    /// The last thing it said on stderr.
    pub fn last_error(&self) -> &str {
        self.err.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("it printed nothing").trim()
    }
}

/// Runs a command to its end. Err reads on from the tool's name:
/// "didn't answer in time".
pub fn run(exe: &Path, args: &[&str], envs: &[(&str, &str)], timeout: Duration) -> Result<Output, String> {
    let mut p = Running::start(exe, args, envs, Stdio::null())?;
    let out = drain(p.child.stdout.take());
    let err = drain(p.child.stderr.take());
    if !p.ended_by(Instant::now() + timeout) {
        return Err("didn't answer in time".into());
    }
    // A helper it left running could hold the pipes open; don't wait on that.
    let grace = Duration::from_secs(2);
    Ok(Output { out: out.recv_timeout(grace).unwrap_or_default(), err: err.recv_timeout(grace).unwrap_or_default() })
}

/// How a tool's JSON-RPC server separates messages.
#[derive(Clone, Copy, PartialEq)]
pub enum Framing {
    /// One JSON object per line (Codex).
    Lines,
    /// `Content-Length` headers, as in LSP (Copilot).
    Headers,
}

/// A tool's own local server, spoken to over its stdin and stdout.
pub struct Rpc {
    stdin: Option<ChildStdin>,
    messages: Receiver<Value>,
    proc: Running,
    framing: Framing,
    deadline: Instant,
    next_id: i64,
}

/// What came back for a call.
#[derive(Debug)]
pub enum RpcError {
    /// The tool answered with an error.
    Refused(String),
    /// No usable answer; reads on from the tool's name.
    Broken(String),
}

impl Rpc {
    pub fn start(exe: &Path, args: &[&str], framing: Framing, timeout: Duration) -> Result<Rpc, String> {
        let mut proc = Running::start(exe, args, &[], Stdio::piped())?;
        let stdin = proc.child.stdin.take();
        drain(proc.child.stderr.take());
        let (tx, messages) = channel();
        let out = proc.child.stdout.take();
        std::thread::spawn(move || {
            let Some(out) = out else { return };
            let mut r = BufReader::new(out.take(MAX_OUTPUT));
            while let Some(m) = read_message(&mut r, framing) {
                if tx.send(m).is_err() {
                    break;
                }
            }
        });
        Ok(Rpc { stdin, messages, proc, framing, deadline: Instant::now() + timeout, next_id: 0 })
    }

    fn send(&mut self, m: &Value) -> Result<(), RpcError> {
        let body = m.to_string();
        let text = match self.framing {
            Framing::Lines => format!("{body}\n"),
            Framing::Headers => format!("Content-Length: {}\r\n\r\n{body}", body.len()),
        };
        let pipe = self.stdin.as_mut().ok_or_else(|| RpcError::Broken("stopped early".into()))?;
        pipe.write_all(text.as_bytes())
            .and_then(|()| pipe.flush())
            .map_err(|_| RpcError::Broken("stopped before it answered".into()))
    }

    pub fn notify(&mut self, method: &str) -> Result<(), RpcError> {
        self.send(&json!({"jsonrpc": "2.0", "method": method}))
    }

    pub fn call(&mut self, method: &str, params: Value) -> Result<Value, RpcError> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))?;
        loop {
            let left = self.deadline.saturating_duration_since(Instant::now());
            let m = self.messages.recv_timeout(left).map_err(|e| {
                RpcError::Broken(match e {
                    RecvTimeoutError::Timeout => "didn't answer in time".into(),
                    RecvTimeoutError::Disconnected => "stopped before it answered".into(),
                })
            })?;
            // Notifications and the server's own requests aren't for us.
            if m.get("method").is_some() || m.get("id").and_then(Value::as_i64) != Some(id) {
                continue;
            }
            if let Some(e) = m.get("error") {
                let why = e.get("message").and_then(Value::as_str).unwrap_or("no reason given");
                return Err(RpcError::Refused(why.to_owned()));
            }
            return Ok(m.get("result").cloned().unwrap_or(Value::Null));
        }
    }
}

impl Drop for Rpc {
    fn drop(&mut self) {
        // Closing its input is how both servers are told to finish.
        self.stdin = None;
        self.proc.ended_by(Instant::now() + Duration::from_secs(2));
    }
}

fn read_message(r: &mut impl BufRead, framing: Framing) -> Option<Value> {
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).ok()? == 0 {
            return None;
        }
        match framing {
            Framing::Lines => {
                // Anything else on stdout is log noise.
                if let Ok(v) = serde_json::from_str(line.trim()) {
                    return Some(v);
                }
            }
            Framing::Headers => {
                let Some(len) = header_length(&line) else { continue };
                // The rest of the headers, up to the blank line.
                loop {
                    line.clear();
                    if r.read_line(&mut line).ok()? == 0 {
                        return None;
                    }
                    if line.trim().is_empty() {
                        break;
                    }
                }
                if len > MAX_OUTPUT {
                    return None;
                }
                let mut buf = vec![0; len as usize];
                r.read_exact(&mut buf).ok()?;
                if let Ok(v) = serde_json::from_slice(&buf) {
                    return Some(v);
                }
            }
        }
    }
}

fn header_length(line: &str) -> Option<u64> {
    let (name, v) = line.split_once(':')?;
    name.trim().eq_ignore_ascii_case("content-length").then(|| v.trim().parse().ok())?
}

/// A stand-in program: `bat` for Windows, `sh` elsewhere.
#[cfg(test)]
pub fn script(dir: &Path, name: &str, bat: &str, sh: &str) -> PathBuf {
    let path = dir.join(if cfg!(windows) { format!("{name}.cmd") } else { name.into() });
    #[cfg(windows)]
    std::fs::write(&path, format!("@echo off\r\n{bat}\r\n")).unwrap();
    #[cfg(unix)]
    {
        // Moved into place by another program: one this process has just
        // written can still be open in a child another test is starting.
        let text = format!("#!/bin/sh\n{sh}\n");
        let made = Command::new("/bin/sh").args(["-c", "printf %s \"$1\" > \"$2\" && chmod 700 \"$2\"", "sh", &text]).arg(&path).status();
        assert!(made.unwrap().success());
    }
    let _ = (bat, sh);
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_both_framings_past_noise() {
        let mut r = "starting…\n{\"id\":1}\n".as_bytes();
        assert_eq!(read_message(&mut r, Framing::Lines).unwrap()["id"], 1);
        assert!(read_message(&mut r, Framing::Lines).is_none());
        let body = r#"{"id":2,"x":"é"}"#;
        let text = format!("noise\r\nContent-Type: x\r\ncontent-length: {}\r\nX: y\r\n\r\n{body}", body.len());
        let mut r = text.as_bytes();
        assert_eq!(read_message(&mut r, Framing::Headers).unwrap()["x"], "é");
        assert!(read_message(&mut r, Framing::Headers).is_none());
    }

    #[test]
    fn the_newest_copy_wins() {
        let dir = tempfile::tempdir().unwrap();
        for (d, age) in [("a", 50), ("b", 5), ("c", 90)] {
            std::fs::create_dir(dir.path().join(d)).unwrap();
            let f = std::fs::File::create(dir.path().join(d).join("x.exe")).unwrap();
            f.set_modified(std::time::SystemTime::now() - Duration::from_secs(age)).unwrap();
        }
        std::fs::create_dir(dir.path().join("empty")).unwrap();
        assert_eq!(newest_in(Some(dir.path().into()), "x.exe").unwrap(), dir.path().join("b").join("x.exe"));
        assert_eq!(newest_in(None, "x.exe"), None);
    }

    /// A shim's grandchild must not outlive the check.
    #[test]
    fn a_hung_tool_and_its_children_are_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let mark = dir.path().join("still-running");
        let shim = script(
            dir.path(),
            "hung",
            "cmd /c \"ping -n 4 127.0.0.1 >nul & echo x> still-running\"",
            "sh -c 'sleep 3; echo x > still-running' &\nwait",
        );
        let t = Instant::now();
        let e = run(&shim, &[], &[], Duration::from_millis(800)).err().unwrap();
        assert!(e.contains("in time"), "{e}");
        assert!(t.elapsed() < Duration::from_secs(3));
        std::thread::sleep(Duration::from_secs(4));
        assert!(!mark.exists(), "the grandchild kept running");
        assert!(run(&dir.path().join("gone.exe"), &[], &[], Duration::from_secs(1)).err().unwrap().contains("couldn't be started"));
    }
}
