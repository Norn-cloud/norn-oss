use std::collections::BTreeMap;

use super::{Facts, Read, Target, data_file};

const SHELL_SKIP: [&str; 24] = [
    "echo", "printf", "rm", "mkdir", "touch", "git", "mv", "ln", "ls", "test", "[", "[[", "cd",
    "export", "local", "declare", "readonly", "unset", "trap", "exit", "return", "set", "shift",
    "cp",
];
const SHELL_PREFIX: [&str; 5] = ["sudo", "exec", "env", "command", "time"];
const PYTHON_CALLS: [&str; 4] = ["open", "load", "read_text", "read_bytes"];

fn words(line: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        match (quote, ch) {
            (Some(open), _) if ch == open => quote = None,
            (Some('"'), '\\') => {
                if let Some(next) = chars.next() {
                    word.push(next);
                }
            }
            (None, '\'' | '"') => quote = Some(ch),
            (None, '#') if word.is_empty() => break,
            (None, ';' | '|' | '&' | '(' | ')') => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
                words.push(ch.to_string());
            }
            (None, _) if ch.is_whitespace() => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
            }
            (Some(_) | None, _) => word.push(ch),
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

fn heredoc(words: &[String]) -> Option<String> {
    words.iter().enumerate().find_map(|(index, word)| {
        let rest = word.strip_prefix("<<")?;
        let rest = rest.strip_prefix('-').unwrap_or(rest);
        let tag = if rest.is_empty() {
            words.get(index.saturating_add(1))?.as_str()
        } else {
            rest
        };
        (!tag.is_empty() && !tag.starts_with('<')).then(|| tag.to_owned())
    })
}

fn variable(word: &str, bindings: &BTreeMap<String, Vec<String>>) -> Vec<String> {
    bindings
        .iter()
        .filter(|(name, _)| {
            word.contains(&format!("${name}")) || word.contains(&format!("${{{name}}}"))
        })
        .flat_map(|(_, targets)| targets.iter().cloned())
        .collect()
}

pub(super) fn shell(text: &str) -> Facts {
    let mut reads = Vec::new();
    let mut bindings: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut lines = text.lines().enumerate();
    while let Some((index, line)) = lines.next() {
        let words = words(line);
        for command in words.split(|word| matches!(word.as_str(), ";" | "|" | "&" | "(" | ")")) {
            let mut rest = command.iter().map(String::as_str).peekable();
            while let Some(word) = rest.peek().copied() {
                if let Some((name, value)) = word.split_once('=')
                    && !name.is_empty()
                    && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                {
                    let mut targets: Vec<String> = data_file(value)
                        .then(|| value.to_owned())
                        .into_iter()
                        .collect();
                    targets.extend(variable(value, &bindings));
                    if !targets.is_empty() {
                        bindings.insert(name.to_owned(), targets);
                    }
                    rest.next();
                } else if SHELL_PREFIX.contains(&word) {
                    rest.next();
                } else {
                    break;
                }
            }
            let Some(program) = rest.next() else {
                continue;
            };
            let skip = SHELL_SKIP.contains(&program.rsplit('/').next().unwrap_or(program));
            let mut redirect = None;
            for word in std::iter::once(program).chain(rest) {
                if matches!(word, ">" | ">>" | "<" | "2>" | "&>") {
                    redirect = Some(word);
                    continue;
                }
                let writes = matches!(redirect.take(), Some(">" | ">>" | "2>" | "&>"))
                    || word.starts_with('>');
                let reading = word.strip_prefix('<').is_some() || (!skip && !writes);
                if !reading || word == program {
                    continue;
                }
                let word = word.trim_start_matches('<');
                let mut targets = variable(word, &bindings);
                if data_file(word.trim_end_matches([')', ';'])) {
                    targets.push(word.to_owned());
                }
                reads.extend(targets.into_iter().map(|target| Read {
                    line: index.saturating_add(1),
                    target: Target::Literal(target),
                }));
            }
        }
        if let Some(tag) = heredoc(&words) {
            for (_, body) in lines.by_ref() {
                if body.trim() == tag {
                    break;
                }
            }
        }
    }
    Facts {
        reads,
        ..Facts::default()
    }
}

fn literals(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if matches!(ch, '\'' | '"') {
            let value: String = chars.by_ref().take_while(|next| *next != ch).collect();
            if data_file(&value) {
                found.push(value);
            }
        }
    }
    found
}

fn identifiers(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .filter(|word| !word.is_empty())
}

fn balanced(text: &str) -> &str {
    let mut depth = 0usize;
    for (index, ch) in text.char_indices() {
        match ch {
            '(' | '[' | '{' => depth = depth.saturating_add(1),
            ')' | ']' | '}' if depth == 0 => return text.get(..index).unwrap_or_default(),
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    text
}

pub(super) fn python(text: &str) -> Facts {
    let code: String = text
        .lines()
        .map(|line| {
            if line.trim_start().starts_with('#') {
                ""
            } else {
                line.split_once(" #").map_or(line, |(code, _)| code)
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let mut bindings: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for line in code.lines() {
        if let Some((name, value)) = line.split_once('=')
            && !value.starts_with('=')
            && let name = name.trim().trim_start_matches("self.")
            && !name.is_empty()
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            let mut targets = literals(value);
            for ident in identifiers(value) {
                targets.extend(bindings.get(ident).into_iter().flatten().cloned());
            }
            if !targets.is_empty() {
                bindings.entry(name).or_default().extend(targets);
            }
        }
    }
    let mut reads = Vec::new();
    for (offset, _) in code.match_indices('(') {
        let before = code.get(..offset).unwrap_or_default();
        let name = before
            .rsplit(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .next()
            .unwrap_or_default();
        if !PYTHON_CALLS.contains(&name) {
            continue;
        }
        let args = balanced(code.get(offset.saturating_add(1)..).unwrap_or_default());
        let receiver = before
            .strip_suffix(name)
            .and_then(|head| head.strip_suffix('.'))
            .map_or("", |head| {
                let start = head
                    .rfind(|c: char| c.is_whitespace() || c == '=' || c == ',')
                    .map_or(0, |index| index.saturating_add(1));
                head.get(start..).unwrap_or_default()
            });
        let mut targets = literals(args);
        targets.extend(literals(receiver));
        for ident in identifiers(args).chain(identifiers(receiver)) {
            targets.extend(bindings.get(ident).into_iter().flatten().cloned());
        }
        targets.sort();
        targets.dedup();
        let line = before.matches('\n').count().saturating_add(1);
        reads.extend(targets.into_iter().map(|target| Read {
            line,
            target: Target::Literal(target),
        }));
    }
    Facts {
        reads,
        ..Facts::default()
    }
}
