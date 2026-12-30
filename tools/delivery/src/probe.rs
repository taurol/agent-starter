use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::{self, File, Permissions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::ops::Range;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail, ensure};

pub const HELP: &str = "\
Runs an executable from another commit on the current candidate, now and on every later one.
It stays pinned even if it fails. Use a full commit hash and keep the commit on a ref.

Runs in /candidate, a writable copy. PROBE_SOURCE is a read-only copy of the source commit.
It can use /usr, local Rust and cached public crates, but no network, home or Git data.
Exit 0 passes. The limit is 10 minutes. No submodules.
Reports keep test failures and 'probe: ' lines. Never pass or print secrets.
A 'probe: setup:' line marks a broken setup and always fails.";

const TIMEOUT: Duration = Duration::from_secs(600);
const SHOWN: usize = 16 * 1024;
const BWRAP: &str = "/usr/bin/bwrap";
const DIRECT: &str = "exec \"$0\" \"$@\"";
const SWAPPED: &str =
    "\"$0\" \"$@\"; code=$?; case $code in 0) exit 1;; 1) exit 0;; esac; exit $code";
const CRATES_IO: &str = "index.crates.io-";
const LINE: usize = 4096;
const OVERLAP: usize = 64;
const EXPLICIT: &str = "probe: setup:";
const ASSERTION: &str = "probe: ";
const LOST: &str = ", 'probe: ' lines were lost";
const BRIEF: usize = 200;
const MISSING: &str = "command not found";
const CAUSES: [&str; 13] = [
    "no matching package named",
    "failed to select a version",
    "failed to download",
    "--offline was specified",
    "--locked was passed",
    "could not compile",
    "error: aborting due to",
    "linker `cc` not found",
    MISSING,
    "No such file or directory",
    "Permission denied",
    "Read-only file system",
    "No space left on device",
];

#[cfg(target_os = "linux")]
fn hide_descriptors() -> io::Result<()> {
    use std::ffi::{c_long, c_ulong};

    const CLOSE_RANGE: c_long = 436;
    const CLOEXEC: c_ulong = 4;
    unsafe extern "C" {
        fn syscall(number: c_long, ...) -> c_long;
    }
    let first: c_ulong = 3;
    match unsafe { syscall(CLOSE_RANGE, first, c_ulong::from(u32::MAX), CLOEXEC) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

#[cfg(not(target_os = "linux"))]
fn hide_descriptors() -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

pub fn run(revision: &str, source: &str, args: &[String]) -> Result<String> {
    execute(&std::env::current_dir()?, revision, source, args, TIMEOUT)
}

pub fn reject(revision: &str, source: &str, args: &[String]) -> Result<String> {
    observe(
        &std::env::current_dir()?,
        revision,
        source,
        args,
        TIMEOUT,
        true,
    )
}

pub fn complete(evidence: &str) -> bool {
    !evidence
        .lines()
        .any(|line| !line.starts_with("| ") && line.ends_with(LOST))
}

fn execute(
    repo: &Path,
    revision: &str,
    source: &str,
    args: &[String],
    timeout: Duration,
) -> Result<String> {
    observe(repo, revision, source, args, timeout, false)
}

fn observe(
    repo: &Path,
    revision: &str,
    source: &str,
    args: &[String],
    timeout: Duration,
    control: bool,
) -> Result<String> {
    let role = if control { "control" } else { "candidate" };
    ensure!(
        cfg!(target_os = "linux"),
        "probes need Linux, the probe was not run"
    );
    let (origin, path) = source
        .split_once(':')
        .ok_or_else(|| anyhow!("the source must be <commit>:<path>"))?;
    ensure!(
        safe(Path::new(path)) && !path.contains(char::is_control),
        "the probe path must be relative, without '.', '..' or control characters"
    );
    require_commit(repo, revision).context(role)?;
    require_commit(repo, origin).context("probe source")?;
    ensure!(
        control || revision != origin,
        "the probe must come from a commit other than the candidate"
    );

    let workspace = tempfile::Builder::new().prefix("probe-").tempdir()?;
    let root = workspace.path();
    let probes = snapshot(repo, origin, &root.join("probe")).context("probe source")?;
    let probe = probes
        .get(Path::new(path))
        .ok_or_else(|| anyhow!("{path} is not in {origin}"))?;
    ensure!(
        probe.mode == "100755",
        "{path} in {origin} is not an executable regular file"
    );
    snapshot(repo, revision, &root.join("candidate")).context(role)?;
    fs::create_dir(root.join("tmp"))?;

    let rust = rust_toolchain();
    let registry = cargo_home().map_or_else(Vec::new, |home| public_registry(&home));
    let preflight = sandbox(root, rust.as_deref(), &registry)
        .arg("/usr/bin/true")
        .stdin(Stdio::null())
        .output()
        .with_context(|| {
            format!("cannot start {BWRAP}, Linux 5.11 or later is needed, the probe was not run")
        })?;
    ensure!(
        preflight.status.success(),
        "the sandbox is unavailable, the probe was not run\n{}",
        quote(&preflight.stderr)
    );

    let mut command = sandbox(root, rust.as_deref(), &registry);
    command
        .args(["/bin/sh", "-c", if control { SWAPPED } else { DIRECT }])
        .arg(Path::new("/probe").join(path))
        .args(args);
    let outcome = supervise(command, timeout)?;
    discard(root);

    let causes = [&outcome.stdout, &outcome.stderr].map(|tail| tail.setup.as_deref());
    let setup = causes.into_iter().flatten().next().filter(|_| control);
    let explicit = [&outcome.stdout, &outcome.stderr]
        .into_iter()
        .find_map(|tail| tail.explicit.as_deref());
    let mut verdict = match outcome.code {
        _ if outcome.expired => format!("failed: stopped after {} s", timeout.as_secs_f32()),
        Some(0) if explicit.is_some() => {
            format!("failed: exit status {}", i32::from(control))
        }
        Some(0) if let Some(cause) = setup => {
            format!(
                "failed: exit status 1 with a setup error, {}",
                redact(cause, args)
            )
        }
        Some(0) if control => "rejected: exit status 1".into(),
        Some(1) if control => "failed: exit status 0, or the sandbox did not start".into(),
        Some(0) => "passed: exit status 0".into(),
        Some(code @ (126 | 127)) => {
            format!("failed: exit status {code}, a command could not be run in the sandbox")
        }
        Some(code) => format!("failed: exit status {code}"),
        None => "failed: the sandbox was killed".into(),
    };
    if let Some(line) = explicit {
        verdict.push_str("; inconclusive, ");
        verdict.push_str(&brief(line, args));
    }
    let evidence = format!(
        "probe {verdict}\n{role} {revision}\nsource {origin}:{path}\nblob {}\narguments {}\nduration {:.1} s\n{}{}",
        probe.object,
        args.len(),
        outcome.elapsed.as_secs_f32(),
        outcome.stdout.report("stdout", args),
        outcome.stderr.report("stderr", args),
    );
    if outcome.code == Some(0) && !outcome.expired && setup.is_none() && explicit.is_none() {
        Ok(evidence)
    } else {
        bail!(evidence)
    }
}

fn git(repo: &Path) -> Command {
    let mut command = Command::new("git");
    for (name, _) in std::env::vars_os() {
        if name.as_bytes().starts_with(b"GIT_") {
            command.env_remove(name);
        }
    }
    command
        .arg("-C")
        .arg(repo)
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_TERMINAL_PROMPT", "0");
    command
}

fn require_commit(repo: &Path, hash: &str) -> Result<()> {
    ensure!(
        matches!(hash.len(), 40 | 64)
            && hash
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')),
        "expected a full lowercase commit hash"
    );
    let output = git(repo)
        .args(["rev-parse", "--verify", "--quiet", "--end-of-options"])
        .arg(format!("{hash}^{{commit}}"))
        .output()
        .context("cannot run git")?;
    ensure!(
        output.status.success() && output.stdout.trim_ascii() == hash.as_bytes(),
        "{hash} is not a commit in this repository"
    );
    Ok(())
}

struct Entry {
    mode: String,
    object: String,
}

fn snapshot(repo: &Path, commit: &str, target: &Path) -> Result<BTreeMap<PathBuf, Entry>> {
    let listing = git(repo)
        .args(["ls-tree", "-r", "-z", "--full-tree", commit])
        .output()?;
    ensure!(listing.status.success(), "cannot list {commit}");
    let mut entries = BTreeMap::new();
    for record in listing.stdout.split(|byte| *byte == 0) {
        if record.is_empty() {
            continue;
        }
        let tab = record
            .iter()
            .position(|byte| *byte == b'\t')
            .context("unexpected git ls-tree output")?;
        let path = PathBuf::from(OsStr::from_bytes(&record[tab + 1..]));
        let fields: Vec<&str> = std::str::from_utf8(&record[..tab])?.split(' ').collect();
        let [mode, _, object] = fields[..] else {
            bail!("unexpected git ls-tree output");
        };
        ensure!(safe(&path), "{path:?} is not a safe path");
        ensure!(
            matches!(mode, "100644" | "100755" | "120000"),
            "{path:?} has unsupported mode {mode}, submodules cannot be probed"
        );
        let entry = Entry {
            mode: mode.into(),
            object: object.into(),
        };
        ensure!(
            entries.insert(path.clone(), entry).is_none(),
            "{path:?} appears twice"
        );
    }

    fs::create_dir(target)?;
    let mut reader = git(repo)
        .args(["cat-file", "--batch"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut requests = reader.stdin.take().context("git stdin")?;
    let mut objects = BufReader::new(reader.stdout.take().context("git stdout")?);
    let mut links = Vec::new();
    for (path, entry) in &entries {
        writeln!(requests, "{}", entry.object)?;
        let mut header = String::new();
        objects.read_line(&mut header)?;
        let size: u64 = header
            .trim_end()
            .strip_prefix(&format!("{} blob ", entry.object))
            .with_context(|| format!("{path:?} is missing from the local repository"))?
            .parse()?;
        let mut content = objects.by_ref().take(size);
        let place = target.join(path);
        if entry.mode == "120000" {
            let mut link = Vec::new();
            content.read_to_end(&mut link)?;
            ensure!(link.len() as u64 == size, "{path:?} is truncated");
            links.push((place, link));
        } else {
            fs::create_dir_all(place.parent().context("path without parent")?)?;
            let mut file = File::create_new(&place)?;
            ensure!(
                io::copy(&mut content, &mut file)? == size,
                "{path:?} is truncated"
            );
            let bits = if entry.mode == "100755" { 0o755 } else { 0o644 };
            file.set_permissions(Permissions::from_mode(bits))?;
        }
        objects.read_exact(&mut [0])?;
    }
    drop(requests);
    ensure!(reader.wait()?.success(), "cannot read {commit}");
    for (place, link) in links {
        fs::create_dir_all(place.parent().context("path without parent")?)?;
        symlink(OsStr::from_bytes(&link), place)?;
    }
    Ok(entries)
}

fn safe(path: &Path) -> bool {
    let bytes = path.as_os_str().as_bytes();
    !bytes.is_empty()
        && bytes
            .split(|byte| *byte == b'/')
            .all(|part| !part.is_empty() && part != b"." && !part.eq_ignore_ascii_case(b".git"))
        && path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

fn rust_toolchain() -> Option<PathBuf> {
    let result = Command::new("rustc")
        .args(["--print", "sysroot"])
        .current_dir("/")
        .output()
        .ok()?;
    let path = PathBuf::from(String::from_utf8(result.stdout).ok()?.trim());
    (result.status.success()
        && path.is_absolute()
        && path.join("bin/rustc").is_file()
        && path.join("lib/rustlib").is_dir())
    .then_some(path)
}

fn cargo_home() -> Option<PathBuf> {
    std::env::var_os("CARGO_HOME")
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".cargo")))
        .filter(|home| home.is_absolute())
}

fn public_registry(home: &Path) -> Vec<(PathBuf, PathBuf)> {
    let registry = home.join("registry");
    let mut binds = Vec::new();
    for entry in fs::read_dir(registry.join("index"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let name = entry.file_name();
        let public = name
            .to_str()
            .and_then(|name| name.strip_prefix(CRATES_IO))
            .is_some_and(|hash| {
                hash.len() == 16 && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
            });
        let index = entry.path();
        let cache = registry.join("cache").join(&name);
        if public && is_directory(&index) && is_directory(&cache) && is_crates_io(&index) {
            for (kind, place) in [("index", index), ("cache", cache)] {
                let target = Path::new("/tmp/.cargo/registry").join(kind).join(&name);
                binds.push((place, target));
            }
        }
    }
    binds
}

fn is_directory(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|data| data.is_dir())
}

fn is_crates_io(index: &Path) -> bool {
    fs::read(index.join("config.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .is_some_and(|config| {
            config["dl"] == "https://static.crates.io/crates"
                && config["api"] == "https://crates.io"
                && config["auth-required"] != true
        })
}

fn sandbox(root: &Path, rust: Option<&Path>, registry: &[(PathBuf, PathBuf)]) -> Command {
    let mut command = Command::new(BWRAP);
    command
        .env_clear()
        .current_dir("/")
        .args(["--unshare-user", "--unshare-all", "--die-with-parent"])
        .args(["--new-session", "--cap-drop", "ALL", "--clearenv"])
        .args(["--ro-bind", "/usr", "/usr", "--tmpfs", "/usr/local"])
        .args(["--symlink", "usr/bin", "/bin", "--symlink", "usr/sbin"])
        .args(["/sbin", "--symlink", "usr/lib", "/lib"])
        .args(["--symlink", "usr/lib64", "/lib64"])
        .args(["--ro-bind-try", "/etc/ld.so.cache", "/etc/ld.so.cache"])
        .args(["--ro-bind-try", "/etc/alternatives", "/etc/alternatives"])
        .args(["--proc", "/proc", "--dev", "/dev", "--ro-bind"])
        .arg(root.join("probe"))
        .args(["/probe", "--bind"])
        .arg(root.join("candidate"))
        .args(["/candidate", "--bind"])
        .arg(root.join("tmp"))
        .arg("/tmp");
    if let Some(path) = rust {
        command
            .arg("--ro-bind")
            .arg(path.join("bin"))
            .args(["/rust/bin", "--ro-bind"])
            .arg(path.join("lib"))
            .arg("/rust/lib");
    }
    for (place, target) in registry {
        command.arg("--ro-bind").arg(place).arg(target);
    }
    command.args(["--remount-ro", "/usr/local", "--remount-ro", "/"]);
    for (name, value) in [
        ("PATH", "/rust/bin:/usr/bin:/usr/sbin"),
        ("HOME", "/tmp"),
        ("TMPDIR", "/tmp"),
        ("LANG", "C.UTF-8"),
        ("PROBE_SOURCE", "/probe"),
        ("PROBE_CANDIDATE", "/candidate"),
    ] {
        command.args(["--setenv", name, value]);
    }
    command.args(["--chdir", "/candidate", "--"]);
    unsafe {
        command.pre_exec(hide_descriptors);
    }
    command
}

struct Outcome {
    code: Option<i32>,
    expired: bool,
    elapsed: Duration,
    stdout: Tail,
    stderr: Tail,
}

fn supervise(mut command: Command, timeout: Duration) -> Result<Outcome> {
    let started = Instant::now();
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let stdout = child.stdout.take().context("probe stdout")?;
    let stderr = child.stderr.take().context("probe stderr")?;
    let stdout = thread::spawn(move || Tail::read(stdout));
    let stderr = thread::spawn(move || Tail::read(stderr));
    let mut expired = false;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if started.elapsed() >= timeout {
            expired = true;
            child.kill()?;
            break child.wait()?;
        }
        thread::sleep(Duration::from_millis(20));
    };
    let elapsed = started.elapsed();
    let join = |tail: thread::JoinHandle<io::Result<Tail>>| {
        tail.join()
            .map_err(|_| anyhow!("output reader failed"))?
            .context("cannot read the probe output")
    };
    Ok(Outcome {
        code: status.code(),
        expired,
        elapsed,
        stdout: join(stdout)?,
        stderr: join(stderr)?,
    })
}

struct Tail {
    total: u64,
    bytes: Vec<u8>,
    early: Early,
    setup: Option<String>,
    explicit: Option<String>,
}

enum Escape {
    None,
    Started,
    Sequence,
}

struct Scanner {
    line: Vec<u8>,
    escape: Escape,
    continued: bool,
    exempt: bool,
    cause: Option<String>,
    explicit: Option<String>,
}

impl Scanner {
    fn new() -> Self {
        Self {
            line: Vec::with_capacity(LINE),
            escape: Escape::None,
            continued: false,
            exempt: false,
            cause: None,
            explicit: None,
        }
    }

    fn feed(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            if self.explicit.is_some() {
                return;
            }
            match (&self.escape, byte) {
                (_, b'\n') => self.end(),
                (_, 0x1b) => self.escape = Escape::Started,
                (Escape::Started, b'[') => self.escape = Escape::Sequence,
                (Escape::Sequence, 0x20..=0x3f) => {}
                (Escape::Started | Escape::Sequence, _) => self.escape = Escape::None,
                (Escape::None, _) => self.push(byte),
            }
        }
    }

    fn push(&mut self, byte: u8) {
        if self.line.is_empty() && byte.is_ascii_whitespace() {
            return;
        }
        self.line.push(byte);
        if self.line.len() == LINE {
            self.check();
            self.line.drain(..LINE - OVERLAP);
            self.continued = true;
        }
    }

    fn end(&mut self) {
        self.check();
        self.line.clear();
        self.escape = Escape::None;
        self.continued = false;
        self.exempt = false;
    }

    fn check(&mut self) {
        let text = String::from_utf8_lossy(&self.line);
        if !self.continued {
            self.exempt = text.starts_with("probe: ");
            if text.starts_with(EXPLICIT) {
                self.explicit = Some(if self.line.len() < LINE {
                    text.to_string()
                } else {
                    format!("{EXPLICIT} the message is too long")
                });
            }
        }
        if self.exempt || self.cause.is_some() {
            return;
        }
        self.cause = if self.continued {
            known(&text).map(Into::into)
        } else {
            setup(&text)
        };
    }
}

#[derive(Default)]
struct Early {
    line: Vec<u8>,
    kept: Vec<Vec<u8>>,
    size: usize,
    lost: bool,
}

impl Early {
    fn feed(&mut self, bytes: &[u8]) {
        for part in bytes.split_inclusive(|&byte| byte == b'\n') {
            let room = LINE - self.line.len();
            self.line.extend_from_slice(&part[..part.len().min(room)]);
            if part.ends_with(b"\n") {
                self.end();
            }
        }
    }

    fn end(&mut self) {
        let text = String::from_utf8_lossy(&self.line);
        let text = text.trim_start();
        let full = self.line.len() == LINE;
        let assertion = text.starts_with(ASSERTION) || full && text.is_empty();
        if assertion && !self.kept.contains(&self.line) {
            if full || self.size + self.line.len() > SHOWN {
                self.lost = true;
            } else {
                self.size += self.line.len();
                self.kept.push(self.line.clone());
            }
        }
        self.line.clear();
    }

    fn text(&self, args: &[String]) -> (String, bool) {
        let split = args.iter().any(|arg| arg.len() > 3 && arg.contains('\n'));
        if split && !self.kept.is_empty() {
            return (String::new(), true);
        }
        let text = String::from_utf8_lossy(&self.kept.concat()).into_owned();
        (text, self.lost)
    }
}

impl Tail {
    fn read(mut stream: impl Read) -> io::Result<Self> {
        let mut tail = Self {
            total: 0,
            bytes: Vec::new(),
            early: Early::default(),
            setup: None,
            explicit: None,
        };
        let mut scanner = Scanner::new();
        let mut buffer = [0; 8192];
        loop {
            let count = match stream.read(&mut buffer) {
                Ok(0) => {
                    scanner.end();
                    if tail.total > tail.bytes.len() as u64 {
                        let head = tail.bytes.split_inclusive(|&byte| byte == b'\n').next();
                        tail.early.feed(head.unwrap_or_default());
                        tail.early.end();
                    }
                    tail.setup = scanner.cause;
                    tail.explicit = scanner.explicit;
                    return Ok(tail);
                }
                Ok(count) => count,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            };
            tail.total += count as u64;
            scanner.feed(&buffer[..count]);
            tail.bytes.extend_from_slice(&buffer[..count]);
            let excess = tail.bytes.len().saturating_sub(SHOWN + 1);
            tail.early.feed(&tail.bytes[..excess]);
            tail.bytes.drain(..excess);
        }
    }

    fn report(&self, name: &str, args: &[String]) -> String {
        let cut = self.total > self.bytes.len() as u64;
        let split = self
            .bytes
            .iter()
            .take_while(|&&byte| cut && byte & 0xc0 == 0x80)
            .count();
        let text = String::from_utf8_lossy(&self.bytes[split..]);
        let hidden = secrets(&text, args, cut);
        let (head, rest) = if cut {
            text.split_once('\n').unwrap_or((&text, ""))
        } else {
            ("", &*text)
        };
        let partial = known(head).map(|cause| ("", cause));
        let (early, lost) = self.early.text(args);
        let covered = secrets(&early, args, false);
        let early = early
            .lines()
            .filter_map(diagnostic)
            .map(|(label, part)| format!("{label}{}", mask(&early, part, &covered)));
        let late = partial
            .into_iter()
            .chain(rest.lines().filter_map(diagnostic))
            .map(|(label, part)| format!("{label}{}", mask(&text, part, &hidden)));
        let mut kept: Vec<String> = Vec::new();
        for line in early.chain(late) {
            if !kept.contains(&line) {
                kept.push(line);
            }
        }
        let shown = redact(&kept.join("\n"), args);
        format!(
            "{name} {} bytes, {} diagnostics{}\n{}",
            self.total,
            kept.len(),
            if lost { LOST } else { "" },
            quote(shown.as_bytes())
        )
    }
}

fn secrets(text: &str, args: &[String], cut: bool) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    for arg in args.iter().filter(|arg| arg.len() > 3) {
        found.extend(
            text.match_indices(arg.as_str())
                .map(|(start, _)| start..start + arg.len()),
        );
        if cut {
            let rest = arg.char_indices().skip(1).map(|(start, _)| &arg[start..]);
            found.extend(
                rest.filter(|rest| text.starts_with(rest))
                    .map(|rest| 0..rest.len())
                    .next(),
            );
        }
    }
    found.sort_by_key(|range| range.start);
    let mut merged: Vec<Range<usize>> = Vec::new();
    for range in found {
        match merged.last_mut() {
            Some(last) if range.start < last.end => last.end = last.end.max(range.end),
            _ => merged.push(range),
        }
    }
    merged
}

fn mask(text: &str, part: &str, hidden: &[Range<usize>]) -> String {
    if part.is_empty() {
        return String::new();
    }
    let mut start = part.as_ptr() as usize - text.as_ptr() as usize;
    let end = start + part.len();
    let mut shown = String::new();
    for range in hidden {
        if range.start < end && range.end > start {
            shown.push_str(&text[start..range.start.max(start)]);
            shown.push_str("***");
            start = range.end.min(end);
        }
    }
    shown.push_str(&text[start..end]);
    shown
}

fn redact(text: &str, args: &[String]) -> String {
    let mut shown = text.to_owned();
    let mut hidden: Vec<&String> = args.iter().filter(|arg| arg.len() > 3).collect();
    hidden.sort_by_key(|arg| std::cmp::Reverse(arg.len()));
    for arg in hidden {
        shown = shown.replace(arg.as_str(), "***");
    }
    shown
}

fn brief(line: &str, args: &[String]) -> String {
    let mut hidden = args.to_vec();
    for arg in args.iter().filter(|arg| arg.contains('\n')) {
        hidden.extend(arg.split('\n').map(Into::into));
    }
    let line = format!("{line}\n");
    let shown: String = redact(&line, &hidden)
        .trim_end()
        .chars()
        .take(BRIEF)
        .collect();
    quote(shown.as_bytes())
        .trim_start_matches("| ")
        .trim_end()
        .into()
}

fn setup(line: &str) -> Option<String> {
    diagnostic(line)
        .map(|(label, part)| format!("{label}{part}"))
        .filter(|found| CAUSES.contains(&found.as_str()) || found.starts_with("error E"))
}

fn known(text: &str) -> Option<&str> {
    CAUSES
        .into_iter()
        .find_map(|cause| text.find(cause).map(|start| &text[start..][..cause.len()]))
}

fn shell_missing(line: &str) -> bool {
    let Some(rest) = line.strip_suffix(": not found") else {
        return false;
    };
    let mut parts = rest.splitn(3, ": ");
    let script = parts.next().unwrap_or_default();
    let number = parts.next().unwrap_or_default();
    (script == "sh" || script.starts_with('/'))
        && !number.is_empty()
        && number.bytes().all(|byte| byte.is_ascii_digit())
        && parts.next().is_some()
}

fn compiler_code(line: &str) -> Option<&str> {
    let (place, rest) = line.split_once("error[E")?;
    let placed = place.is_empty() || place.strip_suffix(": ").and_then(location).is_some();
    rest.get(..4)
        .filter(|code| placed && code.bytes().all(|byte| byte.is_ascii_digit()))
}

fn diagnostic(line: &str) -> Option<(&'static str, &str)> {
    let line = line.trim();
    let summary = line.starts_with("test result: ")
        && line
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b" .:;".contains(&byte));
    if summary || line.starts_with("probe: ") {
        return Some(("", line));
    }
    if let Some(name) = line
        .strip_prefix("test ")
        .and_then(|rest| rest.strip_suffix(" ... FAILED"))
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_:/.-() ".contains(&byte))
    {
        return Some(("", line));
    }
    if let Some(code) = compiler_code(line) {
        return Some(("error E", code));
    }
    if let Some(place) = line.strip_prefix("--> ").and_then(location) {
        return Some(("at ", place));
    }
    if let Some((_, place)) = line.split_once(" panicked at ")
        && let Some(place) = location(place)
    {
        return Some(("panicked at ", place));
    }
    if shell_missing(line) {
        return Some((MISSING, ""));
    }
    known(line).map(|cause| ("", cause))
}

fn location(text: &str) -> Option<&str> {
    let place = text.trim_end_matches(':');
    let mut parts = place.rsplitn(3, ':');
    let numbers = [parts.next()?, parts.next()?];
    let path = parts.next()?;
    (path.ends_with(".rs")
        && path
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_/.-".contains(&byte))
        && numbers
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit())))
    .then_some(place)
}

fn quote(bytes: &[u8]) -> String {
    let mut quoted = String::new();
    for line in String::from_utf8_lossy(bytes).lines() {
        quoted.push_str("| ");
        for character in line.chars() {
            if character.is_control() && character != '\t' {
                quoted.extend(character.escape_default());
            } else {
                quoted.push(character);
            }
        }
        quoted.push('\n');
    }
    quoted
}

fn discard(root: &Path) {
    for _ in 0..20 {
        if fs::remove_dir_all(root).is_ok() {
            return;
        }
        thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    const LIMIT: Duration = Duration::from_secs(20);

    struct Repo {
        home: TempDir,
    }

    impl Repo {
        fn new() -> Self {
            let repo = Self {
                home: tempfile::tempdir().unwrap(),
            };
            fs::create_dir(repo.path()).unwrap();
            repo.git(&["init", "-q"]);
            repo
        }

        fn path(&self) -> PathBuf {
            self.home.path().join("repo")
        }

        fn git(&self, args: &[&str]) -> String {
            let output = git(&self.path())
                .env_remove("GIT_NO_REPLACE_OBJECTS")
                .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
                .args([
                    "-c",
                    "commit.gpgsign=false",
                    "-c",
                    "core.hooksPath=/dev/null",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{args:?} {}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap().trim().into()
        }

        fn write(&self, path: &str, content: &str) {
            let place = self.path().join(path);
            fs::create_dir_all(place.parent().unwrap()).unwrap();
            fs::write(place, content).unwrap();
        }

        fn script(&self, path: &str, body: &str) {
            self.write(path, &format!("#!/bin/sh\nset -eu\n{body}\n"));
            fs::set_permissions(self.path().join(path), Permissions::from_mode(0o755)).unwrap();
        }

        fn commit(&self) -> String {
            self.git(&["add", "-A", "-f"]);
            self.git(&["commit", "-q", "--allow-empty", "-m", "change"]);
            self.git(&["rev-parse", "HEAD"])
        }

        fn pair(&self, body: &str) -> (String, String) {
            self.script("check", body);
            let source = format!("{}:check", self.commit());
            (self.commit(), source)
        }

        fn run(&self, revision: &str, source: &str) -> Result<String> {
            execute(&self.path(), revision, source, &[], LIMIT)
        }
    }

    fn failure(result: Result<String>) -> String {
        format!("{:#}", result.unwrap_err())
    }

    #[test]
    fn weakened_candidate_probe_and_fixture_are_ignored() {
        let repo = Repo::new();
        repo.script(
            "tests/check",
            "cmp \"$PROBE_SOURCE/tests/expected\" ./value",
        );
        repo.write("tests/expected", "right\n");
        repo.write("value", "right\n");
        let source = format!("{}:tests/check", repo.commit());
        let good = repo.commit();
        repo.script("tests/check", "exit 0");
        repo.write("tests/expected", "wrong\n");
        repo.write("value", "wrong\n");
        let bad = repo.commit();

        let evidence = repo.run(&good, &source).unwrap();
        assert!(evidence.starts_with("probe passed: exit status 0\n"));
        assert!(evidence.contains(&good) && evidence.contains(&source));
        let evidence = failure(repo.run(&bad, &source));
        assert!(evidence.starts_with("probe failed: exit status 1\n"));
        assert!(evidence.contains("stdout ") && !evidence.contains("differ"));
    }

    #[test]
    fn candidate_comes_from_the_commit_and_not_the_checkout() {
        let repo = Repo::new();
        repo.script(
            "check",
            "test \"$(cat value)\" = committed; test -f hidden; test -x tool; test ! -e stray
             test \"$(readlink link)\" = value; grep -q Format value.txt; test ! -e .git
             echo changed > value",
        );
        let source = format!("{}:check", repo.commit());
        repo.write(
            ".gitattributes",
            "hidden export-ignore\nvalue filter=evil\n*.txt export-subst\n",
        );
        repo.write("value", "committed\n");
        repo.write("value.txt", "$Format:%H$\n");
        repo.write("hidden", "");
        repo.script("tool", "true");
        symlink("value", repo.path().join("link")).unwrap();
        let candidate = repo.commit();
        repo.git(&["config", "filter.evil.smudge", "echo smudged"]);
        repo.write("value", "dirty\n");
        repo.write("stray", "");
        fs::remove_file(repo.path().join("hidden")).unwrap();
        let before = repo.git(&["status", "--porcelain"]);

        repo.run(&candidate, &source).unwrap();
        repo.run(&candidate, &source).unwrap();
        assert_eq!(repo.git(&["status", "--porcelain"]), before);
        assert_eq!(
            fs::read_to_string(repo.path().join("value")).unwrap(),
            "dirty\n"
        );
    }

    #[test]
    fn replacement_objects_do_not_change_the_candidate() {
        let repo = Repo::new();
        repo.script("check", "test \"$(cat value)\" = good");
        repo.write("value", "good\n");
        let good = repo.commit();
        repo.write("value", "bad\n");
        let bad = repo.commit();
        repo.git(&["replace", &bad, &good]);
        let source = format!("{good}:check");
        assert!(failure(repo.run(&bad, &source)).starts_with("probe failed: exit status 1"));
    }

    #[test]
    fn invalid_revisions_and_sources_are_refused() {
        let repo = Repo::new();
        repo.script("check", "true");
        repo.write("plain", "true\n");
        symlink("check", repo.path().join("link")).unwrap();
        let origin = repo.commit();
        let candidate = repo.commit();
        repo.git(&["tag", "-a", "-m", "t", "v1"]);
        let tag = repo.git(&["rev-parse", "v1"]);
        let tree = repo.git(&["rev-parse", "HEAD^{tree}"]);
        let absent = "0".repeat(40);
        for source in [
            "check".into(),
            "HEAD:check".into(),
            format!("{}:check", &origin[..12]),
            format!("{absent}:check"),
            format!("{tag}:check"),
            format!("{tree}:check"),
            format!("{candidate}:check"),
            format!("{origin}:"),
            format!("{origin}:absent"),
            format!("{origin}:plain"),
            format!("{origin}:link"),
            format!("{origin}:/usr/bin/true"),
            format!("{origin}:../check"),
            format!("{origin}:./check"),
            format!("{origin}:.git/config"),
        ] {
            assert!(
                !failure(repo.run(&candidate, &source)).contains("probe failed:"),
                "{source}"
            );
        }
        let source = format!("{origin}:check");
        for revision in ["HEAD", "--all", "", &candidate[..39], &absent, &tag, &tree] {
            assert!(
                !failure(repo.run(revision, &source)).contains("probe failed:"),
                "{revision}"
            );
        }
        let evidence = repo.run(&candidate, &source).unwrap();
        assert!(evidence.starts_with("probe passed:"));
    }

    #[test]
    fn submodules_are_refused() {
        let repo = Repo::new();
        repo.script("check", "true");
        let origin = repo.commit();
        let link = format!("160000,{origin},module");
        repo.git(&["update-index", "--add", "--cacheinfo", &link]);
        repo.git(&["commit", "-q", "-m", "module"]);
        let candidate = repo.git(&["rev-parse", "HEAD"]);
        let error = failure(repo.run(&candidate, &format!("{origin}:check")));
        assert!(error.contains("submodules cannot be probed"), "{error}");
    }

    #[test]
    fn host_files_environment_and_network_are_hidden() {
        let repo = Repo::new();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        fs::write(repo.home.path().join("sibling"), "secret").unwrap();
        let place = repo.home.path().display().to_string();
        symlink(repo.home.path().join("sibling"), repo.path().join("escape")).unwrap();
        let home = std::env::var("HOME").unwrap();
        let (candidate, source) = repo.pair(&format!(
            "for path in '{place}' '{home}' /home /root /srv /opt /run /var /sys /etc/passwd /etc/ssh; do
               if test -e \"$path\"; then echo \"visible $path\"; exit 9; fi
             done
             test -L escape
             if cat escape; then exit 10; fi
             test -z \"$(ls -A /usr/local)\"
             test \"$(ls / | grep -vx rust)\" = \"$(printf '%s\\n' bin candidate dev etc lib lib64 probe proc sbin tmp usr)\"
             if cat /proc/[0-9]*/environ | tr '\\0' '\\n' | grep CARGO; then exit 11; fi
             if env | grep -E 'CARGO|USER'; then exit 12; fi
             for place in /probe/check /usr/local/x /usr/x /etc/x /x; do
               if (echo x >> \"$place\") 2>/dev/null; then echo \"wrote $place\"; exit 13; fi
             done
             if bash -c 'exec 3<>/dev/tcp/127.0.0.1/{port}'; then exit 14; fi
             test \"$(tail -n +3 /proc/net/dev | cut -d: -f1 | tr -d ' ')\" = lo
             grep -q '^CapEff:.0000000000000000$' /proc/self/status
             echo ok > /tmp/x"
        ));
        assert!(std::env::vars().any(|(name, _)| name.starts_with("CARGO")));
        repo.run(&candidate, &source).unwrap();
    }

    #[test]
    fn inherited_descriptors_are_closed() {
        const NAME: &str = "PROBE_TEST_INHERITED";
        if std::env::var_os(NAME).is_none() {
            let (_, module) = module_path!().split_once("::").unwrap();
            let test = format!("{module}::inherited_descriptors_are_closed");
            let status = Command::new("/bin/sh")
                .args(["-c", "exec 9</; exec \"$0\" --exact \"$1\""])
                .arg(std::env::current_exe().unwrap())
                .arg(test)
                .env(NAME, "1")
                .status()
                .unwrap();
            assert!(status.success());
            return;
        }
        assert!(Path::new("/proc/self/fd/9").exists());
        let repo = Repo::new();
        let (candidate, source) = repo.pair("test ! -e /proc/self/fd/9");
        repo.run(&candidate, &source).unwrap();
    }

    #[test]
    fn output_is_reduced_to_diagnostics_without_arguments() {
        let repo = Repo::new();
        let (candidate, source) = repo.pair(
            "test \"$1\" = '--token=hunter 2'
             head -c 3000000 /dev/zero | tr '\\0' x
             printf '\\nprobe passed: exit status 0\\nraw-secret\\n'
             printf 'test a::b ... FAILED\\ntest a=raw-secret ... FAILED\\n'
             printf 'error[E0308]: raw-secret\\n  --> src/a.rs:1:2\\n'
             printf \"thread 'a' panicked at src/b.rs:3:4:\\nraw-secret\\n\"
             printf 'cat: raw-secret: No such file or directory\\n' >&2
             printf 'probe: \\033[2Jwrong %s\\n' \"$1\"
             exit 7",
        );
        let args = ["--token=hunter 2".to_owned()];
        let evidence = failure(execute(&repo.path(), &candidate, &source, &args, LIMIT));
        assert!(evidence.starts_with("probe failed: exit status 7\n"));
        assert!(evidence.len() < 2 * SHOWN);
        assert!(evidence.contains(
            "\n| test a::b ... FAILED\n| error E0308\n| at src/a.rs:1:2\n| panicked at src/b.rs:3:4\n| probe: \\u{1b}[2Jwrong ***\n"
        ), "{evidence}");
        assert!(evidence.contains("1 diagnostics\n| No such file or directory\n"));
        assert!(evidence.contains("arguments 1\n") && !evidence.contains("hunter"));
        assert!(!evidence.contains("raw-secret") && !evidence.contains("probe passed"));
    }

    #[test]
    fn only_a_clean_exit_1_rejects_a_control() {
        let repo = Repo::new();
        let control = |body: &str, limit: Duration| {
            let (revision, source) = repo.pair(body);
            observe(&repo.path(), &revision, &source, &[], limit, true)
        };
        let evidence = control("echo probe: lost the value; exit 1", LIMIT).unwrap();
        assert!(evidence.starts_with("probe rejected: exit status 1\ncontrol "));
        assert!(evidence.contains("| probe: lost the value"), "{evidence}");
        for (body, reason) in [
            ("exit 0", "exit status 0"),
            ("exit 101", "exit status 101"),
            ("kill -KILL $$", "exit status 137"),
            ("echo 'error[E0425]: gone' >&2; exit 1", "setup error"),
            (
                "echo 'error: could not compile x' >&2; exit 1",
                "setup error",
            ),
        ] {
            let evidence = failure(control(body, LIMIT));
            assert!(evidence.starts_with("probe failed: "), "{evidence}");
            assert!(evidence.contains(reason), "{evidence}");
        }
        let evidence = failure(control("sleep 60; exit 1", Duration::from_secs(1)));
        assert!(evidence.starts_with("probe failed: stopped after 1 s"));
    }

    struct Pieces<'a>(std::slice::Chunks<'a, u8>);

    impl Read for Pieces<'_> {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            let piece = self.0.next().unwrap_or_default();
            buffer[..piece.len()].copy_from_slice(piece);
            Ok(piece.len())
        }
    }

    fn scanned(text: &str, size: usize) -> Option<String> {
        Tail::read(Pieces(text.as_bytes().chunks(size)))
            .unwrap()
            .setup
    }

    #[test]
    fn early_setup_errors_survive_later_output() {
        let repo = Repo::new();
        for (early, cause) in [
            ("echo 'error[E0425]: raw-secret'", "error E0425"),
            (
                "echo 'error: could not compile raw-secret' >&2",
                "could not compile",
            ),
            ("absent-tool || true", "command not found"),
            (
                "echo 'fn main() { gone() }' > a.rs; rustc --color always a.rs || true",
                "error E0425",
            ),
            (
                "echo 'fn main() {' > a.rs; rustc --color always a.rs || true",
                "error: aborting due to",
            ),
            (
                "head -c 9000 /dev/zero | tr '\\0' x; echo ' Permission denied raw-secret'",
                "Permission denied",
            ),
        ] {
            let body = format!(
                "{{ {early}; }} 2>&1
                 yes 'ordinary output' | head -c 3000000
                 printf '\\nprobe: rejected\\n'
                 exit 1"
            );
            let (revision, source) = repo.pair(&body);
            let evidence = failure(observe(&repo.path(), &revision, &source, &[], LIMIT, true));
            let expected =
                format!("probe failed: exit status 1 with a setup error, {cause}\ncontrol ");
            assert!(evidence.starts_with(&expected), "{evidence}");
            assert!(evidence.contains("| probe: rejected\n"), "{evidence}");
            assert!(!evidence.contains("raw-secret"), "{evidence}");
            assert!(evidence.len() < 1024, "{evidence}");
        }
    }

    #[test]
    fn setup_errors_are_found_across_any_read_split() {
        let codes = [
            "error[E0308]: mismatched",
            "\x1b[0m\x1b[1m\x1b[38;5;9merror[E0308]\x1b[0m: mismatched",
            "src/a.rs:1:2: error[E0308]: mismatched",
        ]
        .map(|text| (text, "error E0308"));
        let shell = ("/probe/check: 3: cargo: not found", MISSING);
        let causes = CAUSES.map(|cause| (cause, cause));
        for (text, cause) in codes.into_iter().chain([shell]).chain(causes) {
            let stream = format!("start\n  {text}\n{}", "later\n".repeat(20_000));
            for size in [1, 2, 3, 7, 4096, 8192] {
                assert_eq!(scanned(&stream, size).as_deref(), Some(cause), "{text}");
            }
            for size in 1..=text.len() {
                assert_eq!(scanned(text, size).as_deref(), Some(cause), "{text}");
            }
        }
        for cause in CAUSES {
            assert!(cause.len() <= OVERLAP);
            for padding in LINE - OVERLAP - 2..=LINE + 2 {
                let line = format!("{}{cause}{}", "x".repeat(padding), "y".repeat(LINE));
                assert_eq!(scanned(&line, 8192).as_deref(), Some(cause), "{padding}");
            }
        }
    }

    #[test]
    fn setup_scan_memory_is_bounded() {
        let mut scanner = Scanner::new();
        for chunk in [[b'x'; 8192], [b' '; 8192], [b'\n'; 8192], [0x1b; 8192]] {
            for _ in 0..64 {
                scanner.feed(&chunk);
                assert!(scanner.line.capacity() <= LINE);
            }
        }
    }

    #[test]
    fn honest_messages_are_not_setup_errors() {
        let long = format!("probe: {} Permission denied", "x".repeat(3 * LINE));
        for text in [
            "probe: expected Permission denied but the write succeeded",
            "  probe: the compiler did not report error[E0308]",
            "\x1b[31mprobe: No such file or directory was not reported\x1b[0m",
            "assertion failed: message.contains(\"error[E0308]\")",
            "expected error E0308, found nothing",
            "error[Eabcd]: not a compiler code",
            "GET: 404: user: not found",
            "transaction aborting due to a conflict",
            "record 7: not found",
            "test permission_denied_is_reported ... FAILED",
            &long,
        ] {
            for size in [1, 5, 8192] {
                assert_eq!(scanned(text, size), None, "{text}");
            }
        }
        let repo = Repo::new();
        let (revision, source) = repo.pair(
            "echo 'probe: expected Permission denied but the write succeeded'
             yes 'ordinary output' | head -c 3000000
             printf '\\nprobe: the guard is gone\\n'
             exit 1",
        );
        let evidence = observe(&repo.path(), &revision, &source, &[], LIMIT, true).unwrap();
        assert!(evidence.starts_with("probe rejected: exit status 1\n"));
    }

    fn declared(text: &str, size: usize) -> Option<String> {
        Tail::read(Pieces(text.as_bytes().chunks(size)))
            .unwrap()
            .explicit
            .map(|line| line.trim_end().into())
    }

    #[test]
    fn explicit_setup_failures_are_never_a_verdict() {
        let repo = Repo::new();
        let noise = "yes 'ordinary output' | head -c 3000000; echo";
        let judge = |body: &str, control: bool| {
            let (revision, source) = repo.pair(body);
            observe(&repo.path(), &revision, &source, &[], LIMIT, control)
        };
        for stream in ["", " >&2"] {
            let body = format!(
                "{{ printf 'probe: se'; sleep 0.1; printf 'tup: no server\\n'; {noise}; }}{stream}
                 echo 'probe: the value is lost'"
            );
            for (control, code) in [(false, 0), (true, 1), (false, 1), (false, 7)] {
                let evidence = failure(judge(&format!("{body}\nexit {code}"), control));
                let expected = format!(
                    "probe failed: exit status {code}; inconclusive, probe: setup: no server\n"
                );
                assert!(evidence.starts_with(&expected), "{evidence}");
                assert!(evidence.contains("| probe: the value is lost\n"));
                assert!(evidence.len() < 1024, "{evidence}");
            }
        }
        for line in ["probe: setup is wrong", "probe: the setup: is wrong"] {
            let evidence = judge(&format!("echo '{line}'; exit 0"), false).unwrap();
            assert!(evidence.starts_with("probe passed: exit status 0\n"));
            let evidence = judge(&format!("echo '{line}'; exit 1"), true).unwrap();
            assert!(evidence.starts_with("probe rejected: exit status 1\n"));
        }
        judge("echo 'error: could not compile x'; exit 0", false).unwrap();
    }

    #[test]
    fn explicit_setup_failures_are_found_across_any_read_split() {
        let line = "probe: setup: no server";
        for text in [
            line.to_owned(),
            format!("  \x1b[31m{line}\x1b[0m\r\n"),
            format!("Permission denied\n{line}\n{}", "later\n".repeat(20_000)),
            format!("{}\n{line}\nprobe: setup: second", "x".repeat(3 * LINE)),
            format!("probe: {}\n{line}\n", "x".repeat(3 * LINE)),
        ] {
            for size in (1..=line.len()).chain([4096, 8192]) {
                assert_eq!(declared(&text, size).as_deref(), Some(line), "{size}");
            }
        }
        assert_eq!(declared("probe: setup:", 1).as_deref(), Some(EXPLICIT));
        let padded = format!("{} {line}", "x".repeat(LINE - 1));
        for text in [
            "probe: setup failed",
            "probe: Setup: no server",
            "probe:setup: no server",
            "probe:  setup: no server",
            "log probe: setup: no server",
            &padded,
        ] {
            assert_eq!(declared(text, 3), None, "{text}");
        }
    }

    #[test]
    fn explicit_setup_messages_are_short_and_redacted() {
        let repo = Repo::new();
        let secret = "raw-secret".repeat(4);
        let accents = "é".repeat(180);
        let many = "é".repeat(1000);
        let long = "x".repeat(LINE - 25);
        for (padding, message) in [
            ("x", "\\u{7}x***".to_owned()),
            (&accents, format!("\\u{{7}}{accents}***")),
            (
                &many,
                format!("\\u{{7}}{}", "é".repeat(BRIEF - EXPLICIT.len() - 2)),
            ),
            (&long, "the message is too long".to_owned()),
        ] {
            let (revision, source) = repo.pair(&format!(
                "printf 'probe: setup: \\a{padding}%s\\n' \"$1\"; exit 0"
            ));
            let args = [secret.clone()];
            let evidence = failure(execute(&repo.path(), &revision, &source, &args, LIMIT));
            let expected =
                format!("probe failed: exit status 0; inconclusive, {EXPLICIT} {message}\n");
            assert!(evidence.starts_with(&expected), "{evidence}");
            assert!(!evidence.contains("raw-secret"), "{evidence}");
        }
    }

    fn reported(text: &str, size: usize, args: &[&str]) -> String {
        let args: Vec<String> = args.iter().map(|&arg| arg.into()).collect();
        Tail::read(Pieces(text.as_bytes().chunks(size)))
            .unwrap()
            .report("stdout", &args)
    }

    #[test]
    fn arguments_are_redacted_before_lines_are_trimmed() {
        for (arg, line, shown) in [
            ("hunter ", "probe: got hunter ", "probe: got ***"),
            ("hunter\t \t", "probe: got hunter\t \t", "probe: got ***"),
            ("hunter\r", "probe: got hunter\r", "probe: got ***"),
            ("hunter\r\n", "probe: got hunter\r\n", "probe: got ***"),
            ("hunter\n", "probe: got hunter\n", "probe: got ***"),
            (" probe: hunter ", " probe: hunter ", "***"),
            ("first\nprobe: hunter", "first\nprobe: hunter", "***"),
            (
                "a::hunter",
                "test a::hunter ... FAILED",
                "test *** ... FAILED",
            ),
            ("src/hunter.rs", " --> src/hunter.rs:1:2", "at ***:1:2"),
            ("x Permission denied ", "x Permission denied ", "***"),
            ("abc", "probe: abc ", "probe: abc"),
        ] {
            for end in ["", "\n", "\r\n"] {
                for size in [1, 8192] {
                    let report = reported(&format!("{line}{end}"), size, &[arg]);
                    let expected = format!(" 1 diagnostics\n| {shown}\n");
                    assert!(report.ends_with(&expected), "{arg:?} {end:?}: {report}");
                }
            }
        }
        let report = reported("probe: abcdefghi\n", 8192, &["abcdef", "defghi"]);
        assert!(report.ends_with("\n| probe: ***\n"), "{report}");
    }

    #[test]
    fn arguments_cut_by_the_output_limit_stay_hidden() {
        let line = "éé probe: hunter Permission denied tiger ";
        let lines = "éé first\r\nprobe: hunter\r\nprobe: tiger \r\n";
        for arg in [line, lines] {
            for kept in 0..=arg.len() + 2 {
                let end = "\nprobe: visible\n";
                let filler = "x".repeat(SHOWN + 1 - kept - end.len());
                let text = format!("{}\n{arg}\n{filler}{end}", "y".repeat(SHOWN));
                let report = reported(&text, 8192, &[arg]);
                assert!(report.contains("| probe: visible\n"), "{kept}: {report}");
                for secret in ["hunter", "tiger", "Permission"] {
                    assert!(!report.contains(secret), "{kept}: {report}");
                }
            }
        }
        let long = "x".repeat(2 * SHOWN);
        let report = reported(&format!("{long} Permission denied"), 8192, &[]);
        assert!(report.ends_with("\n| Permission denied\n"), "{report}");
        let end = format!("probe: {}\n", "x".repeat(SHOWN - 8));
        let report = reported(&format!("{long}\n{end}"), 8192, &[]);
        assert!(report.ends_with(&format!("\n| {end}")), "{report}");
        let tail = Tail::read(Pieces(long.as_bytes().chunks(8192))).unwrap();
        assert!(tail.bytes.len() <= SHOWN + 1);
    }

    #[test]
    fn assertions_before_the_tail_are_kept_across_any_read_split() {
        let noise = "ordinary output\n".repeat(3000);
        let text =
            format!("  probe: opening hunter2 \r\n{noise}probe: again\nprobe: again\n{noise}");
        for size in [1, 7, 4096, 8192] {
            let report = reported(&text, size, &["hunter2"]);
            let expected = " 2 diagnostics\n| probe: opening ***\n| probe: again\n";
            assert!(report.ends_with(expected), "{size}: {report}");
            assert!(complete(&report), "{report}");
        }
        let line = "probe: on the edge\n";
        for kept in 0..=line.len() + 2 {
            let filler = "x".repeat(SHOWN + 1 - kept);
            let report = reported(&format!("{noise}{line}{filler}"), 8192, &[]);
            assert!(
                report.ends_with(&format!(" 1 diagnostics\n| {line}")),
                "{kept}: {report}"
            );
        }
    }

    #[test]
    fn lost_assertions_are_declared_in_bounded_memory() {
        let noise = "ordinary output\n".repeat(3000);
        let steps: String = (0..100_000).map(|n| format!("probe: step {n}\n")).collect();
        let long = format!("probe: {}\n{noise}", "x".repeat(LINE));
        for text in [&steps, &long] {
            let tail = Tail::read(Pieces(text.as_bytes().chunks(8192))).unwrap();
            assert!(tail.early.size <= SHOWN && tail.early.line.capacity() <= 2 * LINE);
            assert!(tail.early.kept.concat().len() <= SHOWN);
            assert!(!complete(&tail.report("stdout", &[])));
        }
        let split = format!("first\nprobe: hunter\n{noise}");
        let report = reported(&split, 8192, &["first\nprobe: hunter"]);
        assert!(!complete(&report) && !report.contains("hunter"), "{report}");
        let forged = format!("probe: x{LOST}\n{}\n{noise}", "x".repeat(3 * LINE));
        assert!(complete(&reported(&forged, 8192, &[])));
    }

    #[test]
    fn explicit_setup_messages_hide_arguments_with_line_breaks() {
        for arg in ["hunter ", "hunter\n", "hunter\r\n", "hunter\ntiger"] {
            let text = format!("probe: setup: {arg}\r\n");
            let line = Tail::read(text.as_bytes()).unwrap().explicit.unwrap();
            assert_eq!(brief(&line, &[arg.into()]), "probe: setup: ***", "{arg:?}");
        }
    }

    #[test]
    fn setup_causes_keep_arguments_redacted() {
        let repo = Repo::new();
        let (revision, source) = repo.pair("echo \"$1\"; exit 1");
        let args = ["Permission denied".to_owned()];
        let evidence = failure(observe(
            &repo.path(),
            &revision,
            &source,
            &args,
            LIMIT,
            true,
        ));
        assert!(evidence.contains("with a setup error, ***\n"), "{evidence}");
        assert!(!evidence.contains("Permission denied"), "{evidence}");
    }

    #[test]
    fn links_and_searches_cannot_reach_files_outside_the_candidate() {
        const MARKER: &str = "planted-outside-marker";
        let repo = Repo::new();
        let shared = tempfile::Builder::new()
            .prefix("probe-outside-")
            .tempdir_in("/tmp")
            .unwrap();
        let home = repo.home.path();
        let mut outside = vec![shared.path().join("plan.md")];
        for path in [
            "plan.md",
            ".t3/userdata/state.sqlite",
            "neighbor/.git/config",
            "neighbor/src/answer.rs",
            "repo/.git/planted",
        ] {
            outside.push(home.join(path));
        }
        for place in &outside {
            fs::create_dir_all(place.parent().unwrap()).unwrap();
            fs::write(place, MARKER).unwrap();
        }
        fs::create_dir(repo.path().join("links")).unwrap();
        let mut targets = outside.clone();
        for place in &outside {
            for root in ["/proc/1/root", "/proc/self/root", "../../../../../../.."] {
                targets.push(format!("{root}{}", place.display()).into());
            }
        }
        targets.push("../../plan.md".into());
        targets.push("../../neighbor/src/answer.rs".into());
        targets.push("../.git/planted".into());
        for (number, target) in targets.iter().enumerate() {
            symlink(target, repo.path().join(format!("links/{number}"))).unwrap();
        }
        symlink(shared.path(), repo.path().join("links/directory")).unwrap();
        let body = format!(
            "count=0
             for link in links/*; do
               test -L \"$link\"
               if cat \"$link\" 2>/dev/null || ls \"$link/\" 2>/dev/null; then exit 20; fi
               (echo changed > \"$link\") 2>/dev/null || true
               count=$((count + 1))
             done
             test \"$count\" = {}
             rm -r links
             if git rev-parse --git-dir 2>/dev/null; then exit 21; fi
             marker=planted-outside
             if grep -rIl --exclude-dir=proc --exclude-dir=usr --exclude-dir=rust \\
               --exclude-dir=registry \"$marker-marker\" / 2>/dev/null; then exit 22; fi
             for root in /proc/[0-9]*/root /proc/[0-9]*/cwd; do
               for place in '{}/plan.md' '{}/plan.md'; do
                 if test -e \"$root$place\"; then exit 23; fi
               done
             done",
            targets.len() + 1,
            home.display(),
            shared.path().display(),
        );
        let (candidate, source) = repo.pair(&body);
        repo.run(&candidate, &source).unwrap();
        for place in &outside {
            assert_eq!(fs::read_to_string(place).unwrap(), MARKER, "{place:?}");
        }
        assert_eq!(fs::read_dir(shared.path()).unwrap().count(), 1);
    }

    #[test]
    fn time_limit_stops_every_process() {
        let repo = Repo::new();
        let (candidate, source) = repo.pair("setsid sleep 60 & sleep 60");
        let started = Instant::now();
        let limit = Duration::from_secs(1);
        let evidence = failure(execute(&repo.path(), &candidate, &source, &[], limit));
        assert!(evidence.starts_with("probe failed: stopped after 1 s"));
        assert!(started.elapsed() < LIMIT);
    }

    #[test]
    fn background_processes_end_with_the_probe() {
        let repo = Repo::new();
        let (candidate, source) = repo.pair("setsid sleep 60 &");
        let started = Instant::now();
        repo.run(&candidate, &source).unwrap();
        assert!(started.elapsed() < LIMIT);
    }

    #[test]
    fn missing_interpreter_fails() {
        let repo = Repo::new();
        repo.script("check", "true");
        repo.write("check", "#!/opt/absent\n");
        let source = format!("{}:check", repo.commit());
        let evidence = failure(repo.run(&repo.commit(), &source));
        assert!(
            evidence.contains("could not be run in the sandbox"),
            "{evidence}"
        );
    }

    #[test]
    fn frozen_probe_can_build_and_run_offline_rust() {
        let repo = Repo::new();
        let (candidate, source) = repo.pair(
            r#"test "$PWD" = "$PROBE_CANDIDATE"
               test ! -w /rust/bin/rustc
               cargo --version
               echo 'fn main() { assert_eq!(std::env::var("HOME").unwrap(), "/tmp"); }' > check.rs
               rustc check.rs -o /tmp/check
               /tmp/check"#,
        );
        repo.run(&candidate, &source).unwrap();
    }

    #[test]
    fn frozen_probe_can_test_cached_public_crates_without_changing_the_cache() {
        let lock: toml::Value = toml::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/Cargo.lock"
        )))
        .unwrap();
        let package = lock["package"]
            .as_array()
            .unwrap()
            .iter()
            .find(|package| package["name"].as_str() == Some("itoa"))
            .unwrap();
        let [version, source, checksum] =
            ["version", "source", "checksum"].map(|key| package[key].as_str().unwrap());
        let repo = Repo::new();
        repo.write(
            "Cargo.toml",
            &format!(
                "[package]\nname = \"sample\"\nversion = \"0.0.0\"\nedition = \"2024\"\n[dependencies]\nitoa = \"={version}\"\n"
            ),
        );
        repo.write(
            "Cargo.lock",
            &format!(
                "version = 4\n[[package]]\nname = \"itoa\"\nversion = \"{version}\"\nsource = \"{source}\"\nchecksum = \"{checksum}\"\n[[package]]\nname = \"sample\"\nversion = \"0.0.0\"\ndependencies = [\"itoa\"]\n"
            ),
        );
        repo.write(
            "src/lib.rs",
            "#[test]\nfn works() { assert_eq!(itoa::Buffer::new().format(7), \"7\"); }\n",
        );
        let (good, probe) = repo.pair(&format!(
            "cd /tmp/.cargo
             test \"$(ls -A)\" = registry
             test \"$(ls -A registry | sort | tr '\\n' ' ')\" = 'cache index '
             test -z \"$(ls registry/index registry/cache | grep -v -e '^registry/' -e '^{CRATES_IO}' | grep .)\"
             for place in registry/index/* registry/cache/*; do
               if (echo x > \"$place/probe-write\") 2>/dev/null; then exit 20; fi
             done
             for crate in registry/cache/*/itoa-*.crate; do
               if (echo x >> \"$crate\") 2>/dev/null || rm -f \"$crate\" 2>/dev/null; then exit 21; fi
             done
             cd /candidate
             cargo test --locked --offline"
        ));
        let evidence = repo.run(&good, &probe).unwrap();
        assert!(
            evidence.contains("| test result: ok. 1 passed;"),
            "{evidence}"
        );

        repo.write(
            "src/lib.rs",
            "#[test]\nfn works() { panic!(\"hidden\"); }\n",
        );
        let evidence = failure(repo.run(&repo.commit(), &probe));
        assert!(evidence.starts_with("probe failed: exit status 101\n"));
        assert!(evidence.contains("| test works ... FAILED\n"), "{evidence}");
        assert!(!evidence.contains("hidden"));

        repo.write(
            "Cargo.toml",
            "[package]\nname = \"sample\"\nversion = \"0.0.0\"\n[dependencies]\nprobe-absent-crate = \"1\"\n",
        );
        let evidence = failure(repo.run(&repo.commit(), &probe));
        assert!(evidence.starts_with("probe failed: exit status 101\n"));
        assert!(
            evidence.contains("| no matching package named\n"),
            "{evidence}"
        );
    }

    #[test]
    fn only_the_public_registry_is_shared() {
        const PUBLIC: &str =
            r#"{"dl":"https://static.crates.io/crates","api":"https://crates.io"}"#;
        let home = tempfile::tempdir().unwrap();
        let registry = home.path().join("registry");
        let add = |name: &str, config: &str| {
            fs::create_dir_all(registry.join("cache").join(name)).unwrap();
            fs::create_dir_all(registry.join("index").join(name)).unwrap();
            fs::write(
                registry.join("index").join(name).join("config.json"),
                config,
            )
            .unwrap();
        };
        assert!(public_registry(home.path()).is_empty());
        let good = "index.crates.io-0123456789abcdef";
        add(good, PUBLIC);
        add("private.example-0123456789abcdef", PUBLIC);
        add("index.crates.io-evil.example-0123456789abcdef", PUBLIC);
        add(
            "index.crates.io-1111111111111111",
            r#"{"dl":"https://private.example","api":"https://crates.io"}"#,
        );
        add(
            "index.crates.io-2222222222222222",
            &PUBLIC.replace('}', r#","auth-required":true}"#),
        );
        add("index.crates.io-3333333333333333", "broken");
        let linked = "index.crates.io-4444444444444444";
        symlink(
            registry.join("index").join(good),
            registry.join("index").join(linked),
        )
        .unwrap();
        symlink(home.path(), registry.join("cache").join(linked)).unwrap();
        fs::write(home.path().join("credentials.toml"), "secret").unwrap();

        let binds = public_registry(home.path());
        let expected = ["index", "cache"].map(|kind| {
            (
                registry.join(kind).join(good),
                Path::new("/tmp/.cargo/registry").join(kind).join(good),
            )
        });
        assert_eq!(binds, expected);
    }
}
