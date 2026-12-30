mod language;
mod rust;

use language::{Finding, Language, check_workflow};
use std::path::{Component, Path};
use std::process::ExitCode;
use std::{env, fs, io};

const HELP: &str = "\
policy check <directory>  Reject comments, docstrings and unapproved documents in an exported Git tree";

const APPROVED_DOCUMENTS: [&str; 12] = [
    ".agents/skills/delivery/SKILL.md",
    ".agents/skills/discovery/SKILL.md",
    ".agents/skills/discovery/assets/intent.md",
    ".agents/skills/intent-gaps/SKILL.md",
    ".agents/skills/orchestration/SKILL.md",
    ".agents/skills/orchestration/worker.md",
    ".agents/skills/setup/SKILL.md",
    ".agents/skills/verification/SKILL.md",
    ".agents/skills/verification/simulation.md",
    "AGENTS.md",
    "INTENT.md",
    "LICENSE",
];

const DOCUMENT_EXTENSIONS: &[&str] = &[
    "adoc",
    "asc",
    "asciidoc",
    "chm",
    "creole",
    "djvu",
    "doc",
    "docm",
    "docx",
    "dot",
    "dotx",
    "epub",
    "ipynb",
    "key",
    "markdown",
    "md",
    "mdc",
    "mdown",
    "mdtext",
    "mdtxt",
    "mdwn",
    "mdx",
    "mediawiki",
    "mkd",
    "mkdn",
    "mobi",
    "odp",
    "odt",
    "org",
    "pages",
    "pdf",
    "pod",
    "ppt",
    "pptx",
    "ps",
    "qmd",
    "rdoc",
    "rest",
    "rmd",
    "rst",
    "rtf",
    "tex",
    "text",
    "textile",
    "txt",
    "wiki",
];

const DOCUMENT_NAMES: &[&str] = &[
    "agents",
    "authors",
    "changelog",
    "changes",
    "claude",
    "contributing",
    "contributors",
    "copying",
    "gemini",
    "licence",
    "license",
    "maintainers",
    "notice",
    "readme",
    "roadmap",
    "todo",
];

const UNAPPROVED: &str = "remove this document, it is not an approved intent or workflow file";
const UNSUPPORTED: &str = "remove this file or add its format to tools/policy, text that cannot be parsed may hide comments or documentation";

#[derive(Default)]
struct Report {
    files: usize,
    findings: Vec<(String, Finding)>,
}

fn is_approved(path: &str) -> bool {
    APPROVED_DOCUMENTS.contains(&path) || path.starts_with("intent/") && path.ends_with(".md")
}

fn is_document(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let visible = lower.trim_start_matches('.');
    match visible.rsplit_once('.') {
        Some((_, extension)) => DOCUMENT_EXTENSIONS.contains(&extension),
        None => DOCUMENT_NAMES.contains(&visible),
    }
}

fn is_text(bytes: &[u8]) -> bool {
    let utf16 = |decode: fn([u8; 2]) -> u16| {
        let units = bytes[2..].as_chunks().0.iter().map(|unit| decode(*unit));
        char::decode_utf16(units).all(|c| c.is_ok())
    };
    if bytes.starts_with(&[0xff, 0xfe]) && utf16(u16::from_le_bytes)
        || bytes.starts_with(&[0xfe, 0xff]) && utf16(u16::from_be_bytes)
    {
        return true;
    }
    if !bytes.contains(&0) && std::str::from_utf8(bytes).is_ok() {
        return true;
    }
    if infer::get(bytes).is_some() || bytes.starts_with(b"glTF") {
        return false;
    }
    let content = bytes.iter().filter(|b| **b != 0);
    let total = content.clone().count();
    let printable = content
        .filter(|b| b.is_ascii_graphic() || b.is_ascii_whitespace())
        .count();
    total > 0 && printable * 10 >= total * 9
}

fn is_binary_document(bytes: &[u8]) -> bool {
    infer::is_document(bytes)
        || infer::is_book(bytes)
        || infer::get(bytes).is_some_and(|kind| kind.mime_type() == "application/pdf")
}

fn check_file(path: &str, name: &str, bytes: &[u8]) -> Vec<Finding> {
    if is_approved(path) {
        return Vec::new();
    }
    if is_document(name) || is_binary_document(bytes) {
        return vec![(1, UNAPPROVED.into())];
    }
    let text = std::str::from_utf8(bytes);
    let language = Language::from_name(name).or_else(|| text.ok().and_then(Language::from_shebang));
    match (language, text) {
        (Some(language), Ok(text)) => {
            let mut findings = language.check(name, text);
            if language == Language::Yaml && path.starts_with(".github/workflows/") {
                findings.extend(check_workflow(text));
            }
            findings
        }
        (Some(_), Err(_)) => vec![(1, "source files must be UTF-8".into())],
        (None, _) if bytes.is_empty() || !is_text(bytes) => Vec::new(),
        (None, _) => vec![(1, UNSUPPORTED.into())],
    }
}

fn check_link(root: &Path, link: &Path, path: &str, name: &str) -> io::Result<Vec<Finding>> {
    if is_approved(path) {
        return Ok(vec![(1, "replace this symlink with a regular file".into())]);
    }
    if is_document(name) {
        return Ok(vec![(1, UNAPPROVED.into())]);
    }
    let inside = fs::read_link(link)?.is_relative()
        && fs::canonicalize(link).is_ok_and(|target| {
            target.strip_prefix(root).is_ok_and(|inner| {
                !inner
                    .components()
                    .any(|part| part == Component::Normal(".git".as_ref()))
            })
        });
    Ok(if inside {
        Vec::new()
    } else {
        vec![(
            1,
            "remove this symlink, its target is not in the tree".into(),
        )]
    })
}

fn check_directory(root: &Path, directory: &Path, report: &mut Report) -> Result<(), String> {
    let error = |e: io::Error| format!("{}: {e}", directory.display());
    for entry in fs::read_dir(directory).map_err(error)? {
        let entry = entry.map_err(error)?;
        let file = entry.path();
        let name = entry.file_name();
        if name == ".git" {
            continue;
        }
        let kind = entry.file_type().map_err(error)?;
        if kind.is_dir() {
            check_directory(root, &file, report)?;
            continue;
        }
        report.files += 1;
        let relative = file.strip_prefix(root).map_err(|e| e.to_string())?;
        let error = |e: io::Error| format!("{}: {e}", file.display());
        let findings = match (relative.to_str(), name.to_str()) {
            (Some(path), Some(name)) if kind.is_symlink() => {
                check_link(root, &file, path, name).map_err(error)?
            }
            (Some(path), Some(name)) if kind.is_file() => {
                check_file(path, name, &fs::read(&file).map_err(error)?)
            }
            (Some(_), Some(_)) => vec![(1, "remove this special file".into())],
            _ => vec![(1, "rename this path to valid UTF-8".into())],
        };
        let shown = relative.to_string_lossy().escape_debug().to_string();
        report
            .findings
            .extend(findings.into_iter().map(|finding| (shown.clone(), finding)));
    }
    Ok(())
}

fn check(directory: &str) -> Result<(), String> {
    let root = fs::canonicalize(directory).map_err(|e| format!("{directory}: {e}"))?;
    let mut report = Report::default();
    check_directory(&root, &root, &mut report)?;
    if report.files == 0 {
        return Err(format!("{directory}: no files to check"));
    }
    if report.findings.is_empty() {
        println!("{} files checked", report.files);
        return Ok(());
    }
    report.findings.sort();
    for (path, (line, message)) in &report.findings {
        eprintln!("{path}:{line}: {message}");
    }
    Err(format!("{} violations", report.findings.len()))
}

fn run() -> Result<(), String> {
    let args: Vec<_> = env::args().skip(1).collect();
    match args.as_slice() {
        [] => println!("{HELP}"),
        [flag] if flag == "-h" || flag == "--help" => println!("{HELP}"),
        [cmd, directory] if cmd == "check" => check(directory)?,
        _ => return Err(format!("invalid arguments\n{HELP}")),
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("policy: {error}");
            ExitCode::FAILURE
        }
    }
}
