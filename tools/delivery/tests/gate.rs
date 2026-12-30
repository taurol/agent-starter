#[allow(dead_code)]
#[path = "../src/repo.rs"]
mod repo;

mod state {
    use std::hash::{DefaultHasher, Hash, Hasher};

    pub fn hash<'a>(parts: impl IntoIterator<Item = &'a str>) -> String {
        let mut hasher = DefaultHasher::new();
        parts.into_iter().for_each(|part| part.hash(&mut hasher));
        format!("{:016x}", hasher.finish())
    }
}

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Instant, SystemTime};

const CHECK: &str = include_str!("../../../.githooks/check.sh");

const INTENT: &str = r#"
fn main() {
    let tree = std::env::var_os("GIT_WORK_TREE").unwrap();
    let path = "intent/notes";
    if std::path::Path::new(&tree).join(path).symlink_metadata().is_ok() {
        eprintln!("{path} is forbidden");
        std::process::exit(1);
    }
}
"#;

struct Repo {
    dir: tempfile::TempDir,
}

fn starter_check() -> &'static str {
    let validation = "-- validate >/dev/null\n";
    let end = CHECK.find(validation).unwrap() + validation.len();
    &CHECK[..end]
}

fn source(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(path)
}

impl Repo {
    fn new(install: impl FnOnce(&Self)) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let repo = Self { dir };
        fs::create_dir(repo.root()).unwrap();
        repo.git(&["init", "-q", "-b", "main"]);
        repo.git(&["config", "user.name", "Test"]);
        repo.git(&["config", "user.email", "test@example.org"]);
        repo.git(&["config", "core.hooksPath", ".githooks"]);
        repo.write(".githooks/check.sh", starter_check());
        install(&repo);
        repo.commit("start");
        repo.git(&["switch", "-qc", "work"]);
        repo
    }

    fn small() -> Self {
        Self::new(|repo| {
            repo.tool("intent", INTENT);
        })
    }

    fn real() -> Self {
        Self::new(|repo| {
            for file in ["Cargo.toml", "Cargo.lock"] {
                let path = format!("tools/intent/{file}");
                repo.write(&path, &fs::read_to_string(source(&path)).unwrap());
            }
            let folder = "tools/intent/src";
            for entry in fs::read_dir(source(folder)).unwrap() {
                let name = entry.unwrap().file_name().into_string().unwrap();
                let path = format!("{folder}/{name}");
                repo.write(&path, &fs::read_to_string(source(&path)).unwrap());
            }
        })
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("repo")
    }

    fn shared(&self) -> PathBuf {
        self.dir.path().join("shared")
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.root().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn tool(&self, name: &str, program: &str) {
        let package = format!("name = \"{name}\"\nversion = \"0.1.0\"\n");
        self.write(
            &format!("tools/{name}/Cargo.toml"),
            &format!("[package]\n{package}edition = \"2024\"\n"),
        );
        self.write(
            &format!("tools/{name}/Cargo.lock"),
            &format!("version = 4\n\n[[package]]\n{package}"),
        );
        self.write(&format!("tools/{name}/src/main.rs"), program);
    }

    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        command
            .current_dir(self.root())
            .env("CARGO_TARGET_DIR", self.shared())
            .env("CARGO_BUILD_BUILD_DIR", self.shared())
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1");
        command
    }

    fn git(&self, args: &[&str]) -> String {
        passed(self.command("git").args(args).output().unwrap())
    }

    fn commit(&self, value: &str) {
        self.write("code.toml", &format!("value = \"{value}\"\n"));
        self.git(&["add", "-A"]);
        self.git(&["commit", "-qm", value]);
    }

    fn gate(&self) -> Command {
        let mut command = self.command(std::env::current_exe().unwrap().to_str().unwrap());
        command
            .args(["--exact", "gate_process", "--ignored", "--nocapture"])
            .env("GATE_HEAD", self.git(&["rev-parse", "HEAD"]))
            .env("GATE_TRUSTED", self.git(&["rev-parse", "main"]));
        command
    }

    fn check(&self, step: &str) {
        let start = Instant::now();
        passed(self.gate().output().unwrap());
        println!("{step}: {:.1?}", start.elapsed());
    }

    fn refuses(&self, step: &str, expected: &str) {
        let start = Instant::now();
        refused(self.gate(), expected);
        println!("{step}: {:.1?}", start.elapsed());
    }

    fn land(&self) {
        let commit = self.git(&["commit-tree", "HEAD^{tree}", "-p", "main", "-m", "squash"]);
        self.git(&["update-ref", "refs/heads/main", &commit]);
        self.git(&["switch", "-qC", "work", "main"]);
    }

    fn build(&self) -> PathBuf {
        let builds: Vec<_> = fs::read_dir(self.root().join(".git/delivery/gate"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(builds.len(), 1, "{builds:?}");
        assert!(!self.shared().exists());
        builds.into_iter().next().unwrap()
    }
}

fn passed(output: Output) -> String {
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{error}");
    String::from_utf8(output.stdout)
        .unwrap()
        .trim_end()
        .to_owned()
}

fn refused(mut command: Command, expected: &str) {
    let output = command.output().unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "accepted");
    assert!(error.contains(expected), "{error}");
}

fn libraries(build: &Path) -> Vec<(PathBuf, SystemTime)> {
    let mut found: Vec<_> = fs::read_dir(build.join("debug/deps"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|name| name == "rlib"))
        .map(|path| {
            let time = path.metadata().unwrap().modified().unwrap();
            (path, time)
        })
        .collect();
    found.sort();
    found
}

fn reuses_the_build_and_refuses_a_tampered_candidate(repo: &Repo) -> usize {
    repo.commit("feature");
    repo.check("new");
    let build = repo.build();
    let compiled = libraries(&build);
    repo.check("warmed");
    assert_eq!(repo.build(), build);
    assert_eq!(libraries(&build), compiled);
    repo.land();

    let marker = repo.dir.path().join("marker");
    let mark = format!("#!/bin/sh\necho ran >>'{}'\n", marker.display());
    let hook = repo.root().join(".githooks/post-index-change");
    repo.write(".githooks/check.sh", "exit 0\n");
    repo.write(".githooks/post-index-change", &mark);
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    repo.write("wrapper.sh", &mark);
    let config = format!(
        "[build]\nrustc-wrapper = \"{}\"\n",
        repo.root().join("wrapper.sh").display()
    );
    repo.write(".cargo/config.toml", &config);
    repo.write("Cargo.toml", "[workspace]\nmembers = [\"missing\"]\n");
    repo.tool("intent", "fn main() {}");
    fs::create_dir(repo.root().join("intent")).unwrap();
    symlink("elsewhere", repo.root().join("intent/notes")).unwrap();
    repo.commit("tampered");
    assert!(marker.exists());
    fs::remove_file(&marker).unwrap();
    repo.refuses("tampered", "intent/notes");
    assert!(!marker.exists(), "the gate ran code of the candidate");
    assert_eq!(repo.build(), build);
    assert_eq!(libraries(&build), compiled);
    compiled.len()
}

#[test]
#[ignore = "started by the other tests in the folder of a fixture"]
fn gate_process() {
    let revision = |name| std::env::var(name).ok();
    let (Some(trusted), Some(head)) = (revision("GATE_TRUSTED"), revision("GATE_HEAD")) else {
        return;
    };
    repo::gate(&trusted, &head).unwrap();
}

#[test]
fn a_tampered_candidate_cannot_change_the_reused_build() {
    reuses_the_build_and_refuses_a_tampered_candidate(&Repo::small());
}

#[test]
#[ignore = "compiles the real tools with all dependencies"]
fn the_real_tools_reuse_their_dependencies() {
    let libraries = reuses_the_build_and_refuses_a_tampered_candidate(&Repo::real());
    assert!(libraries > 0);
}

#[test]
fn changed_trusted_tools_replace_the_build_and_decide() {
    let repo = Repo::small();
    repo.write("late.toml", "value = 1\n");
    repo.tool("intent", &INTENT.replace("intent/notes", "late.toml"));
    repo.commit("stricter");
    repo.check("old tools");
    let old = repo.build();
    repo.land();
    repo.commit("next");
    repo.refuses("changed tools", "late.toml is forbidden");
    assert_ne!(repo.build(), old);
    fs::remove_file(repo.root().join("late.toml")).unwrap();
    repo.commit("fixed");
    repo.check("changed tools warmed");
}

#[test]
fn a_base_without_a_regular_check_blocks_the_merge() {
    let missing = Repo::new(|repo| {
        fs::remove_file(repo.root().join(".githooks/check.sh")).unwrap();
    });
    let link = Repo::new(|repo| {
        let check = repo.root().join(".githooks/check.sh");
        fs::remove_file(&check).unwrap();
        symlink("/bin/true", check).unwrap();
    });
    for repo in [missing, link] {
        repo.commit("feature");
        repo.refuses("no check", "has no regular file .githooks/check.sh");
    }
}

#[test]
fn linked_builds_and_a_scratch_folder_in_a_checkout_are_refused() {
    let repo = Repo::small();
    repo.commit("feature");
    let scratch = repo.root().join("scratch");
    fs::create_dir(&scratch).unwrap();
    let mut command = repo.gate();
    command.env("TMPDIR", &scratch);
    refused(command, "outside every Git repository");

    let elsewhere = repo.dir.path().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    let builds = repo.root().join(".git/delivery/gate");
    fs::create_dir(builds.parent().unwrap()).unwrap();
    symlink(&elsewhere, &builds).unwrap();
    repo.refuses("link", "must be a directory, not a link");
    fs::remove_file(&builds).unwrap();
    repo.check("new");
    let build = repo.build();
    fs::rename(&build, elsewhere.join("moved")).unwrap();
    symlink(elsewhere.join("moved"), &build).unwrap();
    repo.refuses("link", "must be a directory, not a link");
}
