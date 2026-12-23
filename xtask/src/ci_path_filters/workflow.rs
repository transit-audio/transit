//! The `paths` and `paths-ignore` lists of a workflow file, read line by line: xtask has no YAML parser, and the
//! lists are written in one plain form. Any other form is an error, never an empty list.

use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default)]
pub struct Triggers {
    pub events: BTreeSet<String>,
    /// The patterns by event and key (`paths` or `paths-ignore`).
    lists: BTreeMap<(String, String), Vec<String>>,
    /// The events with any key of their own (a filter on branches, types or paths).
    pub narrowed: BTreeSet<String>,
    /// The lines of the lists, counted from 1.
    pub lines: BTreeSet<usize>,
}

impl Triggers {
    pub fn list(&self, event: &str, key: &str) -> Option<&[String]> {
        self.lists.get(&(event.to_string(), key.to_string())).map(Vec::as_slice)
    }

    /// The same triggers with `pattern` taken out of the lists (a mutation for the negative controls).
    pub fn without(&self, pattern: &str) -> Triggers {
        let mut out = self.clone();
        for list in out.lists.values_mut() {
            list.retain(|p| p != pattern);
        }
        out
    }

    /// The same triggers with `pattern` added to the lists of `events`.
    pub fn with(&self, events: &[&str], pattern: &str) -> Triggers {
        let mut out = self.clone();
        for ((event, _), list) in &mut out.lists {
            if events.contains(&event.as_str()) {
                list.push(pattern.to_string());
            }
        }
        out
    }
}

pub fn triggers(text: &str) -> Result<Triggers, String> {
    let mut out = Triggers::default();
    let mut inside = false;
    let mut event = String::new();
    let mut list: Option<(String, String)> = None;
    for (n, line) in text.lines().enumerate() {
        let content = line.trim();
        if content.is_empty() || content.starts_with('#') {
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        if indent == 0 {
            inside = content == "on:";
            if content.starts_with("on:") && !inside {
                return Err(format!("line {}: `on:` has its events on the lines below it", n + 1));
            }
            list = None;
            continue;
        }
        if !inside {
            continue;
        }
        let key = content.split_once(':').map(|(key, value)| (key, value.trim()));
        match (indent, key) {
            (2, Some((name, _))) => {
                event = name.to_string();
                out.events.insert(event.clone());
                list = None;
            }
            (4, Some((name, value))) => {
                list = None;
                out.narrowed.insert(event.clone());
                if name.starts_with("paths") {
                    if !value.is_empty() {
                        return Err(format!("line {}: `{name}` has its patterns on the lines below it", n + 1));
                    }
                    list = Some((event.clone(), name.to_string()));
                    out.lists.insert((event.clone(), name.to_string()), Vec::new());
                }
            }
            _ => {
                let Some(key) = &list else { continue };
                let pattern = content.strip_prefix("- '").and_then(|rest| rest.strip_suffix('\'')).filter(|p| indent == 6 && !p.contains('\''));
                let pattern = pattern.ok_or_else(|| format!("line {}: a pattern is written `      - 'pattern'`: {content}", n + 1))?;
                out.lists.entry(key.clone()).or_default().push(pattern.to_string());
                out.lines.insert(n + 1);
            }
        }
    }
    if out.events.is_empty() {
        return Err("no `on:` block".into());
    }
    Ok(out)
}

const EXAMPLE: &str = "name: x\n\non:\n  push:\n    branches: [main]\n    # a note\n    paths:\n      - 'a/**'\n      # another\n      - 'b.md'\n  pull_request:\n  workflow_dispatch:\n\njobs:\n  a:\n    paths:\n      - 'not a trigger'\n";

#[test]
fn the_lists_are_read_by_event_and_key() {
    let read = triggers(EXAMPLE).unwrap();
    assert_eq!(read.list("push", "paths"), Some(&["a/**".to_string(), "b.md".to_string()][..]));
    assert_eq!(read.list("pull_request", "paths"), None);
    assert_eq!(read.events.iter().map(String::as_str).collect::<Vec<_>>(), ["pull_request", "push", "workflow_dispatch"]);
    assert_eq!(read.narrowed.iter().map(String::as_str).collect::<Vec<_>>(), ["push"]);
    assert_eq!(read.lines.iter().copied().collect::<Vec<_>>(), [8, 10]);
}

#[test]
fn a_list_in_another_form_is_refused() {
    for (from, to) in [
        ("- 'b.md'", "- \"b.md\""),
        ("- 'b.md'", "- b.md"),
        ("      - 'b.md'", "    - 'b.md'"),
        ("    paths:\n      - 'a/**'", "    paths: ['a/**']"),
        ("  pull_request:\n", "  pull_request: { paths: ['a/**'] }\n"),
        ("  pull_request:\n", "  pull_request:\n      paths:\n        - 'a/**'\n"),
        ("  pull_request:\n", "  pull_request:\n   paths:\n   - 'a/**'\n"),
        ("  pull_request:\n", "  pull_request:\n    branches:\n      - main\n"),
        ("  pull_request:\n", "  pull_request:\n  pull_request:\n"),
        ("    branches: [main]\n", "    branches: [main]\n    branches: [x]\n"),
        ("    branches: [main]\n", "    branches: [main,\n      x]\n"),
        ("    # a note\n", "    # a note\r    types: [x]\n"),
        ("\njobs:", "\n\"on\": push\njobs:"),
    ] {
        let text = EXAMPLE.replacen(from, to, 1);
        assert_ne!(text, EXAMPLE);
        assert!(triggers(&text).is_err(), "{text}");
    }
    assert!(triggers("on: push\n").is_err());
    assert!(triggers("name: x\n").is_err());
}
