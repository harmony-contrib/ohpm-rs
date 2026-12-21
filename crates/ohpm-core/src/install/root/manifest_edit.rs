//! Apply dependency edits to byte ranges of a validated JSON5 document.
//! serde_json's preserve_order lets us pair decoded keys with source spans.

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::{OhpmError, Result};

struct Member {
    key: Range<usize>,
    value: Range<usize>,
    comma: Option<usize>,
}

fn ambiguous() -> OhpmError {
    OhpmError::new(
        "ManifestEditError",
        "Cannot safely locate unique JSON5 object members",
    )
}

// Strings and comments are opaque, including escaped quotes and continuations.
// Only count separators at the selected object's depth.
fn members(text: &str, offset: usize, object: &Value) -> Result<(usize, Vec<Member>)> {
    static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?s)//[^\r\n\u2028\u2029]*|/\*.*?\*/|"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*'|[{}\[\],:]|[^\s\uFEFF{}\[\],:/"']+"#).unwrap()
    });
    let mut open = None;
    let mut depth = 0;
    let mut fields = Vec::new();
    let mut key = None;
    let mut start = None;
    let mut end = 0;
    for token in TOKEN.find_iter(&text[offset..]) {
        let span = offset + token.start()..offset + token.end();
        match token.as_str() {
            s if s.starts_with('/') => continue,
            "{" if depth == 0 => {
                open = Some(span.start);
                depth = 1;
                continue;
            }
            "," | "}" if depth == 1 => {
                if let Some(key) = key.take() {
                    fields.push(Member {
                        key,
                        value: start.take().ok_or_else(ambiguous)?..end,
                        comma: (token.as_str() == ",").then_some(span.start),
                    });
                }
                if token.as_str() == "}" {
                    break;
                }
                continue;
            }
            ":" if depth == 1 => continue,
            "{" | "[" => depth += 1,
            "}" | "]" => depth -= 1,
            _ if depth == 1 && key.is_none() => {
                key = Some(span);
                continue;
            }
            _ => {}
        }
        start.get_or_insert(span.start);
        end = span.end;
    }
    if fields.len() != object.as_object().ok_or_else(ambiguous)?.len() {
        return Err(ambiguous());
    }
    Ok((open.ok_or_else(ambiguous)?, fields))
}

struct Editor<'a> {
    text: &'a str,
    edits: Vec<(Range<usize>, String)>,
}

impl Editor<'_> {
    fn insert(&mut self, at: usize, fields: &[Member], additions: Vec<String>, has_existing: bool) {
        if additions.is_empty() {
            return;
        }
        let prefix = &self.text[at..fields.first().map_or_else(
            || self.text[at..].find('}').map_or(at, |i| at + i),
            |f| f.key.start,
        )];
        let sep = if let Some((_, indent)) = prefix.rsplit_once('\n') {
            let newline = if prefix.contains("\r\n") {
                "\r\n"
            } else {
                "\n"
            };
            let indent = if indent.trim().is_empty() { indent } else { "" };
            format!(
                "{newline}{indent}{}",
                if fields.is_empty() { "  " } else { "" }
            )
        } else {
            String::new()
        };
        let comma = if has_existing { "," } else { "" };
        let entries = additions.join(&format!(",{sep}"));
        self.edits.push((at..at, format!("{sep}{entries}{comma}")));
    }

    fn remove(&mut self, field: &Member) {
        let mut start = field.key.start;
        let mut end = field.comma.map_or(field.value.end, |c| c + 1);
        // Remove the line only if it contains no other content or comments.
        if let Some(line) = self.text[..start].rfind('\n') {
            if self.text[line + 1..start].trim().is_empty() {
                if let Some(nl) = self.text[end..].find('\n') {
                    if self.text[end..end + nl].trim().is_empty() {
                        start = line + 1;
                        end += nl + 1;
                    }
                }
            }
        }
        self.edits.push((start..end, String::new()));
    }
}

pub(super) fn edit(
    text: &str,
    manifest: &mut Value,
    groups: [(&str, BTreeMap<String, String>); 3],
    requested: Option<&[String]>,
) -> Result<String> {
    let (open, root) = members(text, 0, manifest)?;
    let mut editor = Editor {
        text,
        edits: Vec::new(),
    };
    let mut new_groups = Vec::new();
    let mut expected = Vec::new();
    for (key, mut next) in groups {
        let Some((field, (_, old))) = root
            .iter()
            .zip(manifest.as_object().ok_or_else(ambiguous)?)
            .find(|(_, (name, _))| name.as_str() == key)
        else {
            if !next.is_empty() {
                let entries = next
                    .iter()
                    .map(|(k, v)| entry(k, v))
                    .collect::<Result<Vec<_>>>()?;
                new_groups.push(format!("\"{key}\": {{{}}}", entries.join(", ")));
                expected.push((key, serde_json::to_value(next)?));
            }
            continue;
        };
        let (_, fields) = members(text, field.value.start, old)?;
        let mut last_kept = None;
        for (member, (name, value)) in fields.iter().zip(old.as_object().ok_or_else(ambiguous)?) {
            if requested.is_some_and(|names| !names.contains(name)) {
                next.insert(name.clone(), value.as_str().ok_or_else(ambiguous)?.into());
            }
            if let Some(spec) = next.get(name) {
                last_kept = Some(member);
                if value != spec {
                    editor
                        .edits
                        .push((member.value.clone(), serde_json::to_string(spec)?));
                }
            } else {
                editor.remove(member);
            }
        }
        let additions = next
            .iter()
            .filter(|(k, _)| old.get(k).is_none())
            .map(|(k, v)| entry(k, v))
            .collect::<Result<Vec<_>>>()?;
        // Preserve strict JSON when removing the last declaration.
        if fields.last().is_some_and(|f| f.comma.is_none()) {
            if let Some(comma) = last_kept.and_then(|f| f.comma) {
                editor.edits.push((comma..comma + 1, String::new()));
            }
        }
        editor.insert(
            field.value.start + 1,
            &fields,
            additions,
            last_kept.is_some(),
        );
        expected.push((key, serde_json::to_value(next)?));
    }
    if !new_groups.is_empty() {
        editor.insert(open + 1, &root, new_groups, !root.is_empty());
    }
    for (key, group) in expected {
        manifest[key] = group;
    }
    let mut output = text.to_owned();
    editor.edits.sort_by_key(|(span, _)| (span.start, span.end));
    for (span, replacement) in editor.edits.into_iter().rev() {
        output.replace_range(span, &replacement);
    }
    if json5::from_str::<Value>(&output)? != *manifest {
        return Err(ambiguous());
    }
    Ok(output)
}

fn entry(name: &str, spec: &str) -> Result<String> {
    Ok(format!(
        "{}: {}",
        serde_json::to_string(name)?,
        serde_json::to_string(spec)?
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_trivia_and_only_edits_changed_values() {
        let text = "/* { */ { // {\n name:'a', dependencies:{'a,b':/* } */'1', b:'2',}, }";
        let mut manifest = json5::from_str(text).unwrap();
        let groups = [
            (
                "dependencies",
                BTreeMap::from([("a,b".into(), "3".into()), ("b".into(), "2".into())]),
            ),
            (
                "devDependencies",
                BTreeMap::from([("x".into(), "4".into())]),
            ),
            ("dynamicDependencies", BTreeMap::new()),
        ];
        let output = edit(text, &mut manifest, groups, None).unwrap();
        assert!(output.contains("'a,b':/* } */\"3\", b:'2',"));
        assert!(output.contains("// {\n name:'a'"));
        assert_eq!(manifest["devDependencies"]["x"], "4");
        assert!(manifest.get("dynamicDependencies").is_none());
    }

    #[test]
    fn removing_last_members_keeps_strict_json_valid() {
        let text = r#"{"dependencies":{"a":"1","b":"2","c":"3"}}"#;
        let mut manifest = json5::from_str(text).unwrap();
        let groups = [
            ("dependencies", BTreeMap::from([("a".into(), "1".into())])),
            ("devDependencies", BTreeMap::new()),
            ("dynamicDependencies", BTreeMap::new()),
        ];
        assert_eq!(
            edit(text, &mut manifest, groups, None).unwrap(),
            r#"{"dependencies":{"a":"1"}}"#
        );
    }
}
