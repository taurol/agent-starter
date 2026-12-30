use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::Command;

fn check(root: &Path) -> (bool, Vec<String>) {
    let out = Command::new(env!("CARGO_BIN_EXE_policy"))
        .arg("check")
        .arg(root)
        .output()
        .unwrap();
    let mut lines: Vec<_> = String::from_utf8(out.stderr)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    lines.pop();
    (out.status.success(), lines)
}

fn write(root: &Path, path: &str, content: impl AsRef<[u8]>) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn single(path: &str, content: impl AsRef<[u8]>) -> (bool, Vec<String>) {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), path, content);
    check(dir.path())
}

#[track_caller]
fn accepts(path: &str, content: impl AsRef<[u8]>) {
    let (ok, lines) = single(path, content);
    assert!(ok && lines.is_empty(), "{path}: {lines:#?}");
}

#[track_caller]
fn rejects(path: &str, content: impl AsRef<[u8]>, rows: &[usize], reason: &str) {
    let (ok, lines) = single(path, content);
    let expected: Vec<_> = rows.iter().map(|row| format!("{path}:{row}: ")).collect();
    assert!(
        !ok && lines.len() == expected.len()
            && lines
                .iter()
                .zip(&expected)
                .all(|(line, start)| line.starts_with(start) && line.contains(reason)),
        "{path} {rows:?}: {lines:#?}"
    );
}

const COMMENT: &str = "remove this comment";
const DOCUMENT: &str = "remove this document";
const UNSUPPORTED: &str = "add its format";
const UNPARSED: &str = "cannot parse";

#[test]
fn rust_comments_and_doc_attributes_are_rejected() {
    rejects("a.rs", "fn a() {}\n\n// b\n", &[3], COMMENT);
    rejects("a.rs", "fn é() { \"é\"; } /* b */", &[1], COMMENT);
    rejects(
        "a.rs",
        "//! a\n\n/// b\nfn a() {}\n/** c\n d */\nfn b() {}",
        &[1, 3, 5],
        COMMENT,
    );
    rejects(
        "a.rs",
        "#!/usr/bin/env -S cargo +nightly\n// b\nfn main() {}",
        &[2],
        COMMENT,
    );
    rejects(
        "a.rs",
        "macro_rules! m {\n () => {\n  /// a\n  fn a() {} // b\n };\n}",
        &[3, 4],
        COMMENT,
    );
    rejects(
        "a.rs",
        "#![doc = \"a\"]\n#[doc = include_str!(\"a\")]\n#[cfg_attr(test, doc = \"a\")]\nfn a() {}\nmacro_rules! m { () => {\n#[r#doc = \"a\"] fn b() {} } }",
        &[1, 2, 3, 6],
        "doc attribute",
    );
    rejects("a.rs", "This is a note.", &[1], UNPARSED);
}

#[test]
fn rust_lookalikes_are_accepted() {
    accepts(
        "a.rs",
        r###"#![allow(dead_code)]
#[doc(hidden)]
#[cfg(not(doc))]
pub fn a<'a>(doc: &'a str) -> String {
    let doc = r#"# Title
// text
<!-- text --> /* text */
#[doc = "text"]
"#;
    let url = "https://example.com/a#b";
    let quote = '"';
    let bytes = b"// text";
    format!("{doc}{url}{quote}{bytes:?}")
}
macro_rules! m { ($(#[$meta:meta])* $name:ident) => { $(#[$meta])* fn $name() {} } }
"###,
    );
}

#[test]
fn python_comments_and_docstrings_are_rejected() {
    let hook = "#!/usr/bin/python3 -I\n\"\"\"Checks.\n\nMore.\n\"\"\"\nimport re\n";
    rejects(".claude/hooks/check", hook, &[2], "docstring");
    rejects(
        ".claude/hooks/check",
        "#!/usr/bin/python3 -I\nx = 1  # y\n# z\n",
        &[2, 3],
        COMMENT,
    );
    rejects(
        "a.py",
        "class A:\n    'a'\n    b = 1\n    r'''c'''\n\ndef f():\n    ('a'\n     'b')\n\nasync def g(): 'a'\n",
        &[2, 4, 7, 10],
        "docstring",
    );
    rejects(
        "a.py",
        "__doc__ = 'a'\nf.__doc__ = 'a'\n",
        &[1, 2],
        "__doc__",
    );
    rejects("a.pyi", "# -*- coding: utf-8 -*-\nx: int\n", &[1], COMMENT);
    rejects("a.py", "x = 1\n#!/usr/bin/python3\n", &[2], COMMENT);
}

#[test]
fn python_lookalikes_are_accepted() {
    accepts(
        ".claude/hooks/check",
        r##"#!/usr/bin/env python3
import re

PATTERN = re.compile(
    r"""[^\s"'#]*\.md(?![^\W_])""",
    re.VERBOSE,
)
TEXT = """
# Title
"""


def main():
    print("# text", f"{TEXT}#")
    return "text"


match PATTERN.pattern:
    case "#":
        main()
"##,
    );
}

#[test]
fn bash_comments_are_rejected() {
    rejects(
        ".githooks/pre-commit",
        "#!/usr/bin/env bash\nset -e # a\n# b\n",
        &[2, 3],
        COMMENT,
    );
    rejects(
        "a.sh",
        "echo a\n: <<'END'\na\nEND\n: 'a b'\n",
        &[2, 5],
        "no-op text",
    );
    rejects("a.sh", "#!/usr/bin/python3\necho a\n", &[1], COMMENT);
    rejects(
        "a.sh",
        "#!/bin/sh this explains the script\necho a\n",
        &[1],
        COMMENT,
    );
}

#[test]
fn bash_lookalikes_are_accepted() {
    accepts(
        ".githooks/pre-push",
        r##"#!/usr/bin/env bash
set -euo pipefail
: "${LIMIT:=3}"
declare -A checked=()
while read -r _ object _ _; do
  if [[ $object =~ ^0+$ ]]; then
    continue
  fi
  name=${object#refs/heads/}
  paths=("${name[@]/#/:(literal)}")
  if ((${#paths[@]} == 0 || 16#ff == $#)); then
    echo "# $name" 'a # b' https://example.com/#a
  fi
  while :; do break; done
done
cat <<END
# text
END
"##,
    );
    accepts("tool", "#! /bin/sh -e\nexit 0\n");
}

#[test]
fn data_formats_are_checked() {
    rejects("a.toml", "# a\nb = 1 # c\n", &[1, 2], COMMENT);
    rejects("a.toml", "#!/bin/sh\nb = 1\n", &[1], COMMENT);
    accepts("a.toml", "a = \"# b\"\nc = '''\n# d\n'''\n");
    rejects("a.yml", "# a\nb: 1 # c\n", &[1, 2], COMMENT);
    accepts(
        "a.yaml",
        "a: b#c\nd: 'e # f'\ng: |\n  # Title\n  text\nh: https://example.com/#i\n",
    );
    rejects("a.jsonc", "// a\n{\"b\": 1 /* c */}\n", &[1, 2], COMMENT);
    accepts(
        "a.json",
        "{\"a\": \"# b // c /* d */ https://example.com\"}\n",
    );
    accepts("a.jsonl", "{\"a\": 1}\n{\"a\": 2}\n");
    rejects(".gitignore", "/target/\n# a\n", &[2], COMMENT);
    accepts(".gitignore", "/target/\n\\#a\nb#c\n");
    rejects("a.json", "A note.\n", &[1], UNPARSED);
}

#[test]
fn only_the_cargo_lock_header_is_ignored() {
    let header = "# This file is automatically @generated by Cargo.\n# It is not intended for manual editing.\n";
    accepts("tools/a/Cargo.lock", format!("{header}version = 4\n"));
    rejects(
        "Cargo.lock",
        format!("{header}# a\nversion = 4\n"),
        &[3],
        COMMENT,
    );
    rejects(
        "Cargo.lock",
        format!("version = 4\n{header}"),
        &[2, 3],
        COMMENT,
    );
    rejects(
        "Cargo.lock",
        &header[..header.find('\n').unwrap()],
        &[1],
        COMMENT,
    );
    rejects("Cargo.toml", header, &[1, 2], COMMENT);
}

#[test]
fn script_languages_are_checked() {
    rejects(
        "a.js",
        "#!/usr/bin/env node\n'use strict';\n/** a */\nf(); // b\n",
        &[3, 4],
        COMMENT,
    );
    rejects("a.jsx", "const a = <p>{/* b */}</p>;\n", &[1], COMMENT);
    rejects(
        "a.ts",
        "/// <reference types=\"a\" />\nlet a: number;\n",
        &[1],
        COMMENT,
    );
    rejects("a.tsx", "const a = <p>{/* b */}</p>;\n", &[1], COMMENT);
    accepts(
        "a.tsx",
        "const a = <a href=\"https://example.com/#b\">// text # text</a>;\nconst c = /\\/\\/.*/g;\nconst d = `/* ${c} */`;\n",
    );
    accepts(
        "a.mts",
        "#!/usr/bin/env -S deno run --allow-read\nconst a = <T,>(b: T) => b;\n",
    );
}

#[test]
fn only_approved_documents_are_accepted() {
    for path in [
        "AGENTS.md",
        "INTENT.md",
        "LICENSE",
        "intent/creating.md",
        "intent/a/b.md",
        ".agents/skills/delivery/SKILL.md",
        ".agents/skills/discovery/SKILL.md",
        ".agents/skills/discovery/assets/intent.md",
        ".agents/skills/intent-gaps/SKILL.md",
        ".agents/skills/orchestration/SKILL.md",
        ".agents/skills/orchestration/worker.md",
        ".agents/skills/setup/SKILL.md",
        ".agents/skills/verification/SKILL.md",
        ".agents/skills/verification/simulation.md",
    ] {
        accepts(path, "# Title\n");
    }
    for path in [
        "README.md",
        "CLAUDE.md",
        "agents.md",
        "tools/AGENTS.md",
        "tools/intent/a.md",
        "intent.md",
        "intent/a.MD",
        "intent/a.txt",
        ".agents/skills/other/SKILL.md",
        ".agents/skills/delivery/notes.md",
        ".agents/skills/verification/notes.md",
        ".agents/skills/verification/assets/SKILL.md",
        ".agents/skills/verifications/SKILL.md",
        ".hidden.md",
        "a.Markdown",
        "a.mdx",
        "a.rst",
        "a.adoc",
        "notes.TXT",
        "a.ipynb",
        "README",
        "Changelog",
        ".todo",
        "LICENCE",
        "LICENSE.md",
        "LICENSE.txt",
        "license",
        "tools/LICENSE",
    ] {
        rejects(path, "Title\n", &[1], DOCUMENT);
    }
    rejects(
        "readme",
        "#!/bin/sh\nInstall it with make\n",
        &[1],
        DOCUMENT,
    );
}

#[test]
fn unsupported_text_cannot_pass_silently() {
    for path in [
        "notes",
        "Makefile",
        "a.md.bak",
        "README.en",
        "a.html",
        "a.png",
    ] {
        rejects(path, "Some text\n", &[1], UNSUPPORTED);
    }
    rejects(
        "a.bin",
        "Some text with a trailing zero\0",
        &[1],
        UNSUPPORTED,
    );
    let utf16: Vec<_> = "\u{feff}naïve café"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    rejects("a.bin", utf16, &[1], UNSUPPORTED);
    rejects(
        "a.bin",
        b"One na\xefve note about a caf\xe9",
        &[1],
        UNSUPPORTED,
    );
    rejects("a.rs", b"fn a() {} \xff", &[1], "UTF-8");
    rejects("a.bin", b"%PDF-1.7\n\xff\xfe\0", &[1], DOCUMENT);
}

#[test]
fn binary_assets_and_empty_markers_are_accepted() {
    accepts(
        "design.png",
        b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01\x08\x06\0\0\0\x1f\x15\xc4\x89",
    );
    accepts("a.wav", b"RIFF\x24\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x44\xac\0\0\x88\x58\x01\0\x02\0\x10\0data\0\0\0\0");
    accepts(
        "a.glb",
        b"glTF\x02\0\0\0\x30\0\0\0\x1c\0\0\0JSON{\"asset\":{\"version\":\"2.0\"}}",
    );
    accepts("a.wasm", b"\0asm\x01\0\0\0");
    accepts("a.bin", [0, 159, 146, 150, 1, 2, 255, 7]);
    accepts("a/.gitkeep", "");
}

#[test]
fn symlinks_are_not_followed_and_must_stay_inside() {
    let outside = tempfile::tempdir().unwrap();
    write(outside.path(), "a", "");
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, ".agents/skills/delivery/SKILL.md", "# Title\n");
    write(root, "a.rs", "fn a() {}\n");
    write(root, ".git/description", "Some text\n");
    fs::create_dir(root.join(".claude")).unwrap();
    symlink("../.agents/skills", root.join(".claude/skills")).unwrap();
    symlink("..", root.join(".claude/loop")).unwrap();
    assert_eq!(check(root), (true, vec![]));

    symlink(outside.path(), root.join("absolute")).unwrap();
    symlink("Some text", root.join("dangling")).unwrap();
    symlink(".git/description", root.join("git")).unwrap();
    symlink("a.rs", root.join("INTENT.md")).unwrap();
    symlink("a.rs", root.join("CLAUDE.md")).unwrap();
    let (ok, lines) = check(root);
    assert!(!ok);
    let paths: Vec<_> = lines
        .iter()
        .map(|line| line.split(':').next().unwrap())
        .collect();
    assert_eq!(
        paths,
        ["CLAUDE.md", "INTENT.md", "absolute", "dangling", "git"]
    );
}

#[test]
fn unusable_directories_fail() {
    let dir = tempfile::tempdir().unwrap();
    assert!(!check(dir.path()).0);
    assert!(!check(&dir.path().join("missing")).0);
}
