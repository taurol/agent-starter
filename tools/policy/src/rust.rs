use crate::language::Finding;
use proc_macro2::{Delimiter, TokenStream, TokenTree};
use std::ops::Range;

pub fn check(text: &str, shebang: bool) -> Vec<Finding> {
    let start = if shebang {
        text.find('\n').unwrap_or(text.len())
    } else {
        0
    };
    let source = &text[start..];
    let line = |offset: usize| text[..start + offset].matches('\n').count() + 1;
    let unparsed = |row: usize, error: &dyn std::fmt::Display| {
        (
            row + line(0) - 1,
            format!("cannot parse as Rust, so comments cannot be ruled out: {error}"),
        )
    };
    let stream: TokenStream = match source.parse() {
        Ok(stream) => stream,
        Err(error) => {
            return vec![unparsed(error.span().start().line, &error)];
        }
    };

    let mut spans = Vec::new();
    flatten(stream.clone(), &mut spans);
    let mut findings = Vec::new();
    let mut end = 0;
    let mut tokens = Vec::new();
    for span in spans {
        let gap = &source[end..span.start.max(end)];
        if !gap.trim().is_empty() {
            let comment = end + gap.len() - gap.trim_start().len();
            findings.push((line(comment), "remove this comment".into()));
        }
        let content = &source[span.clone()];
        if content.starts_with("//") || content.starts_with("/*") {
            if span.start >= end {
                findings.push((line(span.start), "remove this comment".into()));
            }
        } else {
            tokens.push((span.start, content));
        }
        end = end.max(span.end);
    }
    let rest = source[end..].trim_start();
    if !rest.is_empty() {
        let comment = source.len() - rest.len();
        findings.push((line(comment), "remove this comment".into()));
    }
    findings.extend(
        doc_attributes(&tokens)
            .into_iter()
            .map(|offset| (line(offset), "remove this doc attribute".into())),
    );
    if let Err(error) = syn::parse2::<syn::File>(stream) {
        findings.push(unparsed(error.span().start().line, &error));
    }
    findings
}

fn flatten(stream: TokenStream, spans: &mut Vec<Range<usize>>) {
    for tree in stream {
        match tree {
            TokenTree::Group(group) if group.delimiter() != Delimiter::None => {
                spans.push(group.span_open().byte_range());
                flatten(group.stream(), spans);
                spans.push(group.span_close().byte_range());
            }
            TokenTree::Group(group) => flatten(group.stream(), spans),
            tree => spans.push(tree.span().byte_range()),
        }
    }
}

fn doc_attributes(tokens: &[(usize, &str)]) -> Vec<usize> {
    let token = |index: usize| tokens.get(index).map_or("", |(_, content)| *content);
    let mut found = Vec::new();
    for hash in 0..tokens.len() {
        if token(hash) != "#" {
            continue;
        }
        let open = hash + 1 + usize::from(token(hash + 1) == "!");
        if token(open) != "[" {
            continue;
        }
        let conditional = token(open + 1) == "cfg_attr";
        let mut depth = 0;
        for (index, (offset, content)) in tokens.iter().enumerate().skip(open) {
            match *content {
                "[" | "(" | "{" => depth += 1,
                "]" | ")" | "}" => depth -= 1,
                "doc" | "r#doc"
                    if token(index + 1) == "="
                        && (index == open + 1 || conditional && token(index - 1) == ",") =>
                {
                    found.push(*offset);
                }
                _ => {}
            }
            if depth == 0 {
                break;
            }
        }
    }
    found
}
