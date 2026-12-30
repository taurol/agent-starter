use crate::repo::Docs;
use pulldown_cmark::{Event, LinkType, Parser, Tag, TagEnd};
use std::collections::BTreeMap;

const SECTIONS: [&str; 3] = ["## Purpose", "## Desired outcome", "## Non-goals"];

fn body_words(text: &str) -> Result<usize, String> {
    let mut headings = 0;
    let mut bodies = [String::new(), String::new(), String::new()];
    let mut in_heading = false;
    let mut title = String::new();
    for (event, span) in Parser::new(text).into_offset_iter() {
        match event {
            Event::Start(Tag::HtmlBlock) => {
                return Err("raw HTML blocks are unsupported, use Markdown instead".into());
            }
            Event::Start(Tag::Heading { .. }) => {
                let heading = text[span.clone()].trim();
                if !text[..span.start]
                    .rsplit('\n')
                    .next()
                    .unwrap()
                    .trim()
                    .is_empty()
                {
                    return Err("headings must be at the top level".into());
                }
                match headings {
                    0 if heading.starts_with("# ") => {}
                    0 => return Err("expected # followed by a title".into()),
                    n if SECTIONS.get(n - 1) == Some(&heading) => {}
                    _ => return Err(format!("unexpected heading {heading}")),
                }
                headings += 1;
                in_heading = true;
            }
            Event::End(TagEnd::Heading(_)) => in_heading = false,
            Event::Text(s) | Event::Code(s) if in_heading => {
                if headings == 1 {
                    title.push_str(&s);
                }
            }
            Event::Text(s) | Event::Code(s) => {
                if headings < 2 {
                    return Err("content before ## Purpose".into());
                }
                bodies[headings - 2].push_str(&s);
            }
            Event::SoftBreak
            | Event::HardBreak
            | Event::End(TagEnd::Paragraph | TagEnd::Item | TagEnd::CodeBlock)
                if headings >= 2 =>
            {
                bodies[headings - 2].push(' ')
            }
            _ => {}
        }
    }
    if title.trim().is_empty() {
        return Err("expected a nonempty # title".into());
    }
    if headings != SECTIONS.len() + 1 {
        return Err("expected # title, ## Purpose, ## Desired outcome, ## Non-goals".into());
    }
    let mut words = 0;
    for (name, body) in SECTIONS.into_iter().zip(bodies) {
        if body.trim().is_empty() {
            return Err(format!("{name} is empty (use None when applicable)"));
        }
        words += body.split_whitespace().count();
    }
    Ok(words)
}

fn resolve(source: &str, path: &str) -> Result<String, String> {
    let mut parts: Vec<_> = source.split('/').collect();
    parts.pop();
    for part in path.split('/') {
        match part {
            "." | "" => {}
            ".." => {
                parts
                    .pop()
                    .ok_or_else(|| format!("{source}: link escapes repository: {path}"))?;
            }
            _ => parts.push(part),
        }
    }
    Ok(parts.join("/"))
}

fn relative(source: &str, target: &str) -> String {
    let mut folder: Vec<_> = source.split('/').collect();
    folder.pop();
    let dest: Vec<_> = target.split('/').collect();
    let shared = folder.iter().zip(&dest).take_while(|(a, b)| a == b).count();
    "../".repeat(folder.len() - shared) + &dest[shared..].join("/")
}

#[derive(Default)]
struct Links {
    destinations: BTreeMap<usize, (usize, String)>,
    errors: Vec<String>,
}

fn links(source: &str, text: &str, mut visit: impl FnMut(&str)) -> Links {
    let parser = Parser::new(text);
    let mut links = Links::default();
    let mut record = |url: &str, used: bool| {
        let path = url.split(['#', '?']).next().unwrap();
        if path.is_empty() || path.starts_with("//") || path.contains(':') {
            return;
        }
        if path.starts_with('/') {
            links
                .errors
                .push(format!("{source}: use a relative intent link for {url}"));
            return;
        }
        let Some(span) = text.substr_range(path) else {
            links
                .errors
                .push(format!("{source}: use an unescaped intent link for {url}"));
            return;
        };
        match resolve(source, path) {
            Ok(dest) => {
                if used {
                    visit(&dest);
                }
                links.destinations.insert(span.start, (span.end, dest));
            }
            Err(e) => links.errors.push(e),
        }
    };
    for (_, definition) in parser.reference_definitions().iter() {
        record(&definition.dest, false);
    }
    for event in parser {
        if let Event::Start(Tag::Link {
            link_type:
                LinkType::Inline | LinkType::Reference | LinkType::Collapsed | LinkType::Shortcut,
            dest_url,
            ..
        }) = event
        {
            record(&dest_url, true);
        }
    }
    links
}

pub fn validate(docs: &Docs) -> Result<BTreeMap<String, usize>, String> {
    inspect(docs, |_, _| {})
}

pub fn inspect(
    docs: &Docs,
    mut visit_link: impl FnMut(&str, &str),
) -> Result<BTreeMap<String, usize>, String> {
    let mut errors = Vec::new();
    if !docs.is_empty() && !docs.contains_key("INTENT.md") {
        errors.push("feature intent requires INTENT.md".into());
    }
    let mut counts = BTreeMap::new();
    for (path, text) in docs {
        let limit = if path == "INTENT.md" { 250 } else { 200 };
        match body_words(text) {
            Err(e) => errors.push(format!("{path}: {e}")),
            Ok(count) if count > limit => errors.push(format!(
                "{path}: {count} words exceeds the {limit} word limit"
            )),
            Ok(count) => {
                counts.insert(path.clone(), count);
            }
        }
        let links = links(path, text, |dest| visit_link(path, dest));
        errors.extend(links.errors);
        for (_, target) in links.destinations.values() {
            if !docs.contains_key(target) {
                errors.push(format!("{path}: broken intent link to {target}"));
            }
        }
    }
    if errors.is_empty() {
        Ok(counts)
    } else {
        Err(errors.join("\n"))
    }
}

pub fn move_document(docs: &mut Docs, from: &str, to: &str) -> Result<(), String> {
    if from == "INTENT.md" || to == "INTENT.md" {
        return Err("only feature intent can move".into());
    }
    if !docs.contains_key(from) {
        return Err(format!("{from} does not exist"));
    }
    if docs.contains_key(to) {
        return Err(format!("{to} already exists"));
    }
    let mut moved = Docs::new();
    for (path, original) in docs.iter() {
        let source = if path == from { to } else { path };
        let mut text = original.clone();
        let links = links(path, original, |_| {});
        if !links.errors.is_empty() {
            return Err(links.errors.join("\n"));
        }
        for (start, (end, dest)) in links.destinations.into_iter().rev() {
            if path == from || dest == from {
                let target = if dest == from { to } else { &dest };
                text.replace_range(start..end, &relative(source, target));
            }
        }
        moved.insert(source.to_owned(), text);
    }
    *docs = moved;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(body: &str) -> String {
        format!(
            "# A title\n\n## Purpose\n\n{body}\n\n## Desired outcome\n\nWorks\n\n## Non-goals\n\nNone\n"
        )
    }

    #[test]
    fn exact_limits_count_visible_body_text() {
        let mut docs = Docs::from([
            ("INTENT.md".into(), doc(&"word ".repeat(248))),
            ("intent/a.md".into(), doc(&"word ".repeat(198))),
        ]);
        let counts = validate(&docs).unwrap();
        assert_eq!(counts["INTENT.md"], 250);
        assert_eq!(counts["intent/a.md"], 200);
        for path in docs.keys() {
            let mut too_big = docs.clone();
            too_big.get_mut(path).unwrap().push_str("extra");
            assert!(validate(&too_big).is_err());
        }
        docs.insert(
            "INTENT.md".into(),
            doc("[one two](intent/a.md \"ignore me\"). **three**"),
        );
        assert_eq!(validate(&docs).unwrap()["INTENT.md"], 5);
    }

    #[test]
    fn html_blocks_cannot_hide_body_words() {
        let text = doc(&format!("Visible\n\n<div>{}</div>", "word ".repeat(251)));
        assert!(body_words(&text).unwrap_err().contains("raw HTML"));
        assert_eq!(body_words(&doc("Hello <em>there</em>")).unwrap(), 4);
    }

    #[test]
    fn rejects_incomplete_or_unexpected_sections() {
        for text in [
            doc(" "),
            doc("purpose").replace("# A title", "# ###"),
            doc("purpose").replace("# A title", "# <span></span>"),
            doc("purpose").replace("## Purpose", "> ## Purpose"),
            doc("purpose").replace("## Purpose", "## Goal"),
            doc("purpose") + "### Extra",
            doc("purpose").replace("Works", ""),
            doc("purpose").replace("None", ""),
        ] {
            assert!(body_words(&text).is_err());
        }
    }

    #[test]
    fn moving_features_changes_only_destinations() {
        let mut docs = Docs::from([
            (
                "INTENT.md".into(),
                doc("[file][a] and [again][a]\n\n[a]: intent/a.md"),
            ),
            (
                "intent/a.md".into(),
                doc("[root](../INTENT.md) [b](b.md) [web](https://example.com)"),
            ),
            (
                "intent/b.md".into(),
                doc("a.md `[a](a.md)` [a.md](a.md#purpose \"Title\")"),
            ),
        ]);
        move_document(&mut docs, "intent/a.md", "intent/new/a.md").unwrap();
        validate(&docs).unwrap();
        assert_eq!(
            docs["intent/b.md"],
            doc("a.md `[a](a.md)` [a.md](new/a.md#purpose \"Title\")")
        );
        assert!(docs["INTENT.md"].contains("[a]: intent/new/a.md"));
        assert!(docs["intent/new/a.md"].contains("[root](../../INTENT.md) [b](../b.md)"));
        docs.remove("intent/b.md");
        assert!(validate(&docs).unwrap_err().contains("intent/b.md"));
    }
}
