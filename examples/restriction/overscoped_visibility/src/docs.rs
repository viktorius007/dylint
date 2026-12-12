//! What rustdoc resolves by name, read from documentation text without rustdoc: intra-doc link
//! targets, and the identifier paths doctests use. Both over-approximate: a false match only
//! keeps a visibility.

/// The Rust paths an intra-doc link in `doc` may resolve, each as its segments: the destination
/// of `[text](dest)`, `[text][dest]` and `[label]: dest`, and the text of a shortcut link
/// `[path]`. Disambiguators (`struct@`, `()`, `!`) and generic arguments are removed.
pub fn link_targets(doc: &str) -> Vec<Vec<String>> {
    let mut out = Vec::new();
    for line in doc.lines() {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix('[')
            && let Some((_, dest)) = rest.split_once("]:")
        {
            push_path(&mut out, dest.trim());
        }
    }
    let raw = doc.as_bytes();
    let mut index = 0;
    while let Some(offset) = doc[index..].find('[') {
        let open = index + offset;
        let Some(close) = doc[open + 1..].find(']').map(|offset| open + 1 + offset) else {
            break;
        };
        let text = &doc[open + 1..close];
        let after = raw.get(close + 1).copied();
        match after {
            Some(b'(') => {
                let mut depth = 1usize;
                let end = doc[close + 2..].find(|c| {
                    match c {
                        '(' => depth += 1,
                        ')' => depth -= 1,
                        _ => {}
                    }
                    depth == 0
                });
                if let Some(end) = end {
                    push_path(&mut out, &doc[close + 2..close + 2 + end]);
                }
            }
            Some(b'[') => {
                if let Some(end) = doc[close + 2..].find(']') {
                    let dest = &doc[close + 2..close + 2 + end];
                    push_path(&mut out, if dest.is_empty() { text } else { dest });
                }
            }
            _ => push_path(&mut out, text),
        }
        index = open + 1;
    }
    out.sort();
    out.dedup();
    out
}

fn push_path(out: &mut Vec<Vec<String>>, raw: &str) {
    let raw = raw.trim().trim_matches('`').trim();
    if raw.is_empty() || raw.contains("://") || raw.starts_with('#') || raw.contains(".html") {
        return;
    }
    let raw = raw.split_once('@').map_or(raw, |(_, path)| path);
    let raw = raw
        .trim_end_matches("()")
        .trim_end_matches('!')
        .trim_end_matches("{}")
        .trim_end_matches("[]");
    let mut path = String::new();
    let mut depth = 0usize;
    for c in raw.chars() {
        match c {
            '<' => depth += 1,
            '>' => depth = depth.saturating_sub(1),
            _ if depth == 0 => path.push(c),
            _ => {}
        }
    }
    let segments: Vec<String> = path
        .split("::")
        .map(|segment| segment.trim().to_owned())
        .collect();
    if segments.iter().all(|segment| is_ident(segment)) {
        out.push(segments);
    }
}

fn is_ident(text: &str) -> bool {
    let mut chars = text.chars();
    chars
        .next()
        .is_some_and(|first| first.is_alphabetic() || first == '_')
        && chars.all(|c| c.is_alphanumeric() || c == '_')
}

/// The identifier paths in the Rust code blocks of `doc`: fenced blocks whose info string does
/// not name another language or `ignore`, and blocks indented by four spaces. A path is
/// `a::b::c`; a method call contributes its name alone.
pub fn doctest_paths(doc: &str) -> Vec<Vec<String>> {
    let mut code = String::new();
    let mut fence: Option<(String, bool)> = None;
    let mut previous_blank = true;
    for line in doc.lines() {
        let trimmed = line.trim_start();
        if let Some((marker, rust)) = &fence {
            if trimmed.starts_with(marker) {
                fence = None;
            } else if *rust {
                code.push_str(trimmed.strip_prefix("# ").unwrap_or(trimmed));
                code.push('\n');
            }
            continue;
        }
        let marker: String = trimmed
            .chars()
            .take_while(|&c| c == '`' || c == '~')
            .collect();
        if marker.len() >= 3 {
            let info = trimmed[marker.len()..].trim();
            fence = Some((marker, is_rust_info(info)));
        } else if previous_blank && line.starts_with("    ") && !trimmed.is_empty() {
            code.push_str(trimmed);
            code.push('\n');
            continue;
        }
        previous_blank = trimmed.is_empty();
    }
    paths_in(&code)
}

fn is_rust_info(info: &str) -> bool {
    info.split([',', ' '])
        .filter(|word| !word.is_empty())
        .all(|word| {
            matches!(
                word,
                "rust"
                    | "no_run"
                    | "should_panic"
                    | "compile_fail"
                    | "edition2015"
                    | "edition2018"
                    | "edition2021"
                    | "edition2024"
                    | "test_harness"
            ) || word.starts_with("E0")
        })
}

fn paths_in(code: &str) -> Vec<Vec<String>> {
    let mut out = Vec::new();
    let chars: Vec<char> = code.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        let c = chars[index];
        if c.is_alphabetic() || c == '_' {
            let after_dot = index > 0 && chars[index - 1] == '.';
            let mut segments = Vec::new();
            loop {
                let start = index;
                while index < chars.len() && (chars[index].is_alphanumeric() || chars[index] == '_')
                {
                    index += 1;
                }
                segments.push(chars[start..index].iter().collect::<String>());
                if index + 2 < chars.len()
                    && chars[index] == ':'
                    && chars[index + 1] == ':'
                    && (chars[index + 2].is_alphabetic() || chars[index + 2] == '_')
                {
                    index += 2;
                } else {
                    break;
                }
            }
            if after_dot {
                segments.truncate(1);
            }
            out.push(segments);
        } else {
            index += 1;
        }
    }
    out.sort();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::{doctest_paths, link_targets};

    fn paths(list: &[&[&str]]) -> Vec<Vec<String>> {
        list.iter()
            .map(|path| path.iter().map(|&segment| segment.to_owned()).collect())
            .collect()
    }

    #[test]
    fn link_forms() {
        let doc = "See [`Foo`], [the bar](crate::m::bar()), [x][struct@Baz<T>], \
                   [a link](https://example.com) and [`Quux::new`].\n\n[label]: crate::Label\n";
        assert_eq!(
            link_targets(doc),
            paths(&[
                &["Baz"],
                &["Foo"],
                &["Quux", "new"],
                &["crate", "Label"],
                &["crate", "m", "bar"],
                &["label"],
            ])
        );
    }

    #[test]
    fn doctest_code_only() {
        let doc = "Text with Outside::path.\n\n```\nlet x = a::B::new();\nx.run();\n```\n\n\
                   ```text\nNot::code\n```\n";
        assert_eq!(
            doctest_paths(doc),
            paths(&[&["a", "B", "new"], &["let"], &["run"], &["x"]])
        );
    }
}
