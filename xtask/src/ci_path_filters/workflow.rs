//! The triggers and jobs of a workflow file, read line by line: xtask has no YAML parser, and the files are written in
//! one plain form. Any other form is an error, never passed over: what this does not know could narrow a trigger.

use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default)]
pub struct Triggers {
    /// The top-level keys of the file.
    pub top: BTreeSet<String>,
    /// The keys of each event with their values, empty for a list.
    pub events: BTreeMap<String, BTreeMap<String, String>>,
    /// The patterns by event and key (`paths` or `paths-ignore`).
    lists: BTreeMap<(String, String), Vec<String>>,
    /// The lines of the lists, counted from 1.
    pub lines: BTreeSet<usize>,
}

impl Triggers {
    pub fn list(&self, event: &str, key: &str) -> Option<&[String]> {
        self.lists.get(&(event.to_string(), key.to_string())).map(Vec::as_slice)
    }

    /// The same triggers with `pattern` taken out of the lists (a mutation for the negative controls).
    #[cfg(test)]
    pub fn without(&self, pattern: &str) -> Triggers {
        let mut out = self.clone();
        for list in out.lists.values_mut() {
            list.retain(|p| p != pattern);
        }
        out
    }

    /// The same triggers with `pattern` added to the lists of `events`.
    #[cfg(test)]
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

/// The key and value of a line `key: value`. A key in quotes, an anchor or a merge is another form.
fn plain_key(content: &str) -> Option<(&str, &str)> {
    let (key, value) = content.split_once(':')?;
    let plain = !key.is_empty() && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    (plain && (value.is_empty() || value.starts_with(' '))).then(|| (key, value.trim()))
}

/// The lines that hold something, with their number and indent: no blank line and no comment.
fn lines(text: &str) -> Result<Vec<(usize, usize, &str)>, String> {
    let mut out = Vec::new();
    for (n, line) in text.split('\n').enumerate() {
        // YAML ends a line, and a comment, at more characters than `\n`.
        if line.contains(|c: char| (c.is_control() && c != '\t') || ['\u{2028}', '\u{2029}', '\u{feff}'].contains(&c)) {
            return Err(format!("line {}: a control character", n + 1));
        }
        let content = line.trim();
        if content.is_empty() || content.starts_with('#') {
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        if !line[..indent].bytes().all(|b| b == b' ') {
            return Err(format!("line {}: an indent of something else than spaces", n + 1));
        }
        out.push((n + 1, indent, content));
    }
    Ok(out)
}

pub fn triggers(text: &str) -> Result<Triggers, String> {
    let mut out = Triggers::default();
    let mut top = "";
    let mut event = String::new();
    let mut key = String::new();
    for (n, indent, content) in lines(text)? {
        let unknown = |what: &str| Err(format!("line {n}: {what}: {content}"));
        if indent == 0 {
            let Some((name, value)) = plain_key(content) else { return unknown("a top-level key is written `key:`") };
            if name == "on" && !value.is_empty() {
                return unknown("`on:` has its events on the lines below it");
            }
            if !out.top.insert(name.to_string()) {
                return unknown("a second key of this name");
            }
            top = name;
            continue;
        }
        if top != "on" {
            continue;
        }
        match indent {
            2 => {
                let Some((name, "")) = plain_key(content) else {
                    return unknown("an event is written `  event:`, with its keys on the lines below it");
                };
                if out.events.insert(name.to_string(), BTreeMap::new()).is_some() {
                    return unknown("a second event of this name");
                }
                (event, key) = (name.to_string(), String::new());
            }
            4 if event == "schedule" && content.starts_with("- cron: ") => {}
            4 => {
                let Some((name, value)) = plain_key(content) else { return unknown("a key of an event is written `    key:`") };
                let list = name.starts_with("paths");
                if list && !value.is_empty() {
                    return unknown("a path list has its patterns on the lines below it");
                }
                let Some(keys) = out.events.get_mut(&event) else { return unknown("a key without an event") };
                if keys.insert(name.to_string(), value.to_string()).is_some() {
                    return unknown("a second key of this name");
                }
                if list {
                    out.lists.insert((event.clone(), name.to_string()), Vec::new());
                }
                key = name.to_string();
            }
            _ => {
                if let Some(list) = out.lists.get_mut(&(event.clone(), key.clone())) {
                    let pattern = content.strip_prefix("- '").and_then(|rest| rest.strip_suffix('\'')).filter(|p| indent == 6 && !p.contains('\''));
                    let Some(pattern) = pattern else { return unknown("a pattern is written `      - 'pattern'`") };
                    super::glob::matches(pattern, "").map_err(|e| format!("line {n}: {e}"))?;
                    list.push(pattern.to_string());
                    out.lines.insert(n);
                } else if indent < 6 || key != "inputs" {
                    // Only the inputs of a manual start nest deeper, and they narrow nothing.
                    return unknown("a form of trigger this does not read");
                }
            }
        }
    }
    if out.events.is_empty() {
        return Err("no `on:` block".into());
    }
    Ok(out)
}

/// The keys right below the top-level key `block`, each with its value and the lines below it.
type Keys<'a> = BTreeMap<&'a str, (&'a str, Vec<(usize, &'a str)>)>;

/// Read the keys at `indent` from `lines`. A key that has a value has nothing below it: a second line would go on
/// with the value.
fn keys<'a>(lines: &[(usize, usize, &'a str)], indent: usize) -> Result<Keys<'a>, String> {
    let mut out = Keys::new();
    let mut last = None;
    for (n, at, content) in lines.iter().copied() {
        let unknown = |what: &str| Err(format!("line {n}: {what}: {content}"));
        if at == indent {
            let Some((name, value)) = plain_key(content) else { return unknown("a key is written `key:`") };
            if out.insert(name, (value, Vec::new())).is_some() {
                return unknown("a second key of this name");
            }
            last = Some(name);
            continue;
        }
        match last.and_then(|name| out.get_mut(name)) {
            Some(("", below)) if at > indent => below.push((at, content)),
            _ => return unknown("a form this does not read"),
        }
    }
    Ok(out)
}

fn block<'a>(text: &'a str, name: &str) -> Result<Vec<(usize, usize, &'a str)>, String> {
    let lines = lines(text)?;
    let start = lines.iter().position(|(_, indent, content)| *indent == 0 && content.strip_suffix(':') == Some(name));
    let start = start.ok_or_else(|| format!("no `{name}:` block"))?;
    Ok(lines.into_iter().skip(start + 1).take_while(|(_, indent, _)| *indent > 0).collect())
}

/// The names of the variables the workflow sets for every job.
pub fn environment(text: &str) -> Result<BTreeSet<&str>, String> {
    Ok(keys(&block(text, "env")?, 2)?.into_keys().collect())
}

/// One job: the value of each of its keys, and the lines of its steps with their indent.
pub struct Job<'a> {
    pub name: &'a str,
    pub keys: BTreeMap<&'a str, &'a str>,
    pub steps: Vec<(usize, &'a str)>,
}

/// The jobs of a workflow, in order.
pub fn jobs(text: &str) -> Result<Vec<Job<'_>>, String> {
    let lines = block(text, "jobs")?;
    let mut out = Vec::new();
    let mut rest = lines.as_slice();
    while let Some(((n, indent, content), after)) = rest.split_first() {
        let Some((name, "")) = plain_key(content).filter(|_| *indent == 2) else {
            return Err(format!("line {n}: a job is written `  job:`: {content}"));
        };
        let end = after.iter().position(|(_, indent, _)| *indent <= 2).unwrap_or(after.len());
        let (body, next) = after.split_at(end);
        let mut found = keys(body, 4)?;
        let steps = found.get_mut("steps").map(|(_, below)| std::mem::take(below)).unwrap_or_default();
        out.push(Job { name, keys: found.into_iter().map(|(key, (value, _))| (key, value)).collect(), steps });
        rest = next;
    }
    Ok(out)
}

#[cfg(test)]
const EXAMPLE: &str = "name: x\n\non:\n  push:\n    branches: [main]\n    # a note\n    paths:\n      - 'a/**'\n      # another\n      - 'b.md'\n  pull_request:\n  workflow_dispatch:\n\njobs:\n  a:\n    paths:\n      - 'not a trigger'\n";

#[test]
fn the_lists_are_read_by_event_and_key() {
    let read = triggers(EXAMPLE).unwrap();
    assert_eq!(read.list("push", "paths"), Some(&["a/**".to_string(), "b.md".to_string()][..]));
    assert_eq!(read.list("pull_request", "paths"), None);
    assert_eq!(read.events.keys().map(String::as_str).collect::<Vec<_>>(), ["pull_request", "push", "workflow_dispatch"]);
    let push = BTreeMap::from([("branches", "[main]"), ("paths", "")].map(|(k, v)| (k.to_string(), v.to_string())));
    assert_eq!(read.events["push"], push);
    assert!(read.events["pull_request"].is_empty());
    assert_eq!(read.top.iter().map(String::as_str).collect::<Vec<_>>(), ["jobs", "name", "on"]);
    assert_eq!(read.lines.iter().copied().collect::<Vec<_>>(), [8, 10]);
}

#[test]
fn a_list_in_another_form_is_refused() {
    for (from, to) in [
        ("- 'b.md'", "- \"b.md\""),
        ("- 'b.md'", "- b.md"),
        ("- 'b.md'", "- '!b.md'"),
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

#[test]
fn the_inputs_of_a_manual_start_and_a_schedule_are_read_over() {
    let text = "on:\n  schedule:\n    - cron: '17 6 * * 1'\n  workflow_dispatch:\n    inputs:\n      sign:\n        type: boolean\njobs:\n";
    assert_eq!(triggers(text).unwrap().events.keys().map(String::as_str).collect::<Vec<_>>(), ["schedule", "workflow_dispatch"]);
}

#[test]
fn a_job_is_read_by_key_and_another_form_is_refused() {
    let text = "env:\n  A: x\njobs:\n  a:\n    if: true\n    # a note\n    steps:\n      - run: b\n        if: c\n  d:\n    steps:\n      - run: |\n          e: f\n";
    assert_eq!(environment(text).unwrap(), BTreeSet::from(["A"]));
    let read = jobs(text).unwrap();
    assert_eq!(read.iter().map(|job| job.name).collect::<Vec<_>>(), ["a", "d"]);
    assert_eq!(read[0].keys, BTreeMap::from([("if", "true"), ("steps", "")]));
    assert_eq!(read[0].steps, [(6, "- run: b"), (8, "if: c")]);
    for (from, to) in [
        ("    if: true\n", "    if: true\n      && false\n"),
        ("    if: true\n", "    if: true\n    if: x\n"),
        ("  a:\n", "  a: {}\n"),
        ("  a:\n", "   a:\n"),
    ] {
        let edited = text.replacen(from, to, 1);
        assert_ne!(edited, text);
        assert!(jobs(&edited).is_err(), "{edited}");
    }
}
