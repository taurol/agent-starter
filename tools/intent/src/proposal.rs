use crate::repo::Docs;
use std::collections::BTreeMap;
use std::iter;

const LONGEST_GAP: usize = 20;

pub fn render(
    binding: &str,
    current: &Docs,
    after: &Docs,
    moves: &BTreeMap<String, String>,
) -> Result<Option<String>, String> {
    let mut changes = Vec::new();
    for (path, text) in after {
        let action = match current.get(path) {
            Some(old) if same_text(old, text) => continue,
            Some(_) => format!("Replace `{path}` with:"),
            None => format!("Create `{path}`:"),
        };
        reject_invisible(path, text)?;
        let fence = fence(text);
        changes.push(format!(
            "{action}\n\n{fence}markdown\n{}\n{fence}",
            lines(text)
        ));
    }
    for path in current.keys().filter(|path| !after.contains_key(*path)) {
        changes.push(format!("Delete `{path}`"));
    }
    if changes.is_empty() {
        return Ok(None);
    }
    for (from, to) in moves {
        changes.push(format!("Move `{from}` to `{to}`, updating links to it"));
    }
    Ok(Some(format!(
        "Save exactly these intent changes to {binding}?\n\n{}\n\nReply Yes to approve all of them.",
        changes.join("\n\n")
    )))
}

pub fn same_text(a: &str, b: &str) -> bool {
    lines(a) == lines(b)
}

fn lines(text: &str) -> String {
    let lines: Vec<_> = text.trim_end().lines().map(str::trim_end).collect();
    lines.join("\n")
}

fn fence(text: &str) -> String {
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    iter::repeat_n('`', 3.max(longest + 1)).collect()
}

fn reject_invisible(path: &str, text: &str) -> Result<(), String> {
    let text = lines(text);
    let hidden = text.chars().find(|c| {
        c.is_control() && !matches!(c, '\n' | '\t')
            || matches!(c,
                '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}' | '\u{200e}' | '\u{200f}'
                | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'
                | '\u{e0000}'..='\u{e007f}')
    });
    if let Some(c) = hidden {
        return Err(format!(
            "{path}: remove the invisible character U+{:04X}, the user cannot see it",
            c as u32
        ));
    }
    let mut gaps = text.split(|c: char| c == '\n' || !c.is_whitespace());
    if gaps.any(|gap| gap.chars().count() > LONGEST_GAP) {
        return Err(format!(
            "{path}: shorten the long run of spaces, it can push text out of the user's view"
        ));
    }
    Ok(())
}
