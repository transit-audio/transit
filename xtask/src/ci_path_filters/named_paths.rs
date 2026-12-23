//! The repository paths a source file names: the arguments of `include_str!` and its siblings, string literals that
//! hold a path, and `join("a").join("b")` chains in Rust; the words outside comments in scripts and workflows.

use proc_macro2::{Delimiter, TokenStream, TokenTree};
use std::collections::BTreeSet;

/// A path a file names, from the repository root, and the line it is on.
#[derive(Debug, PartialEq)]
pub struct Named {
    pub line: usize,
    pub path: String,
    /// The argument of `include_str!`, `include_bytes!` or `include!`: the build reads it, whatever the file is for.
    pub include: bool,
}

/// The paths named in Rust source at `file`. `tops` are the first path segments worth finding.
pub fn in_rust(file: &str, text: &str, tops: &BTreeSet<&str>) -> Result<Vec<Named>, String> {
    let includes = ["include_str!", "include_bytes!", "include!"].iter().any(|name| text.contains(name));
    if !includes && !tops.iter().any(|top| text.contains(top)) {
        return Ok(Vec::new());
    }
    let tokens: TokenStream = text.parse().map_err(|e| format!("{file}: {e}"))?;
    let mut out = Vec::new();
    walk(file, tokens, tops, &mut out);
    Ok(out)
}

/// The value and line of a token that is a string literal.
fn string(token: &TokenTree) -> Option<(String, usize)> {
    let TokenTree::Literal(literal) = token else { return None };
    match syn::Lit::new(literal.clone()) {
        syn::Lit::Str(value) => Some((value.value(), literal.span().start().line)),
        _ => None,
    }
}

/// The only token of a group in parentheses, when it is a string.
fn only_string(token: Option<&TokenTree>) -> Option<(String, usize)> {
    let Some(TokenTree::Group(group)) = token else { return None };
    let mut tokens = group.stream().into_iter();
    let value = string(&tokens.next()?)?;
    tokens.next().is_none().then_some(value)
}

fn is_punct(token: Option<&TokenTree>, c: char) -> bool {
    matches!(token, Some(TokenTree::Punct(p)) if p.as_char() == c)
}

fn is_ident(token: Option<&TokenTree>, names: &[&str]) -> bool {
    matches!(token, Some(TokenTree::Ident(ident)) if names.iter().any(|name| ident == name))
}

fn walk(file: &str, tokens: TokenStream, tops: &BTreeSet<&str>, out: &mut Vec<Named>) {
    let tokens: Vec<TokenTree> = tokens.into_iter().collect();
    let mut i = 0;
    while i < tokens.len() {
        // A doc comment is the attribute `#[doc = "..."]`.
        if is_punct(tokens.get(i), '#') {
            let at = i + 1 + usize::from(is_punct(tokens.get(i + 1), '!'));
            if let Some(TokenTree::Group(group)) = tokens.get(at)
                && group.delimiter() == Delimiter::Bracket
                && is_ident(group.stream().into_iter().next().as_ref(), &["doc"])
            {
                i = at + 1;
                continue;
            }
        }
        if is_ident(tokens.get(i), &["include_str", "include_bytes", "include"])
            && is_punct(tokens.get(i + 1), '!')
            && let Some((value, line)) = only_string(tokens.get(i + 2))
        {
            let folder = file.rsplit_once('/').map_or("", |(folder, _)| folder);
            out.extend(crate::doc_links::resolve(folder, &value).map(|path| Named { line, path, include: true }));
            i += 3;
            continue;
        }
        // `.join("a").join("b")` names `a/b`; a join of anything else ends the chain, which then names a folder.
        let mut chain: Option<(String, usize)> = None;
        while is_punct(tokens.get(i), '.')
            && is_ident(tokens.get(i + 1), &["join"])
            && let Some((part, line)) = only_string(tokens.get(i + 2))
        {
            chain = Some(chain.map_or((part.clone(), line), |(path, first)| (format!("{path}/{part}"), first)));
            i += 3;
        }
        if let Some((path, line)) = chain {
            out.extend(paths_in(&path, tops).map(|path| Named { line, path, include: false }));
            continue;
        }
        match &tokens[i] {
            TokenTree::Group(group) => walk(file, group.stream(), tops, out),
            token => {
                if let Some((value, line)) = string(token)
                    && !value.contains(char::is_whitespace)
                {
                    out.extend(paths_in(&value, tops).map(|path| Named { line, path, include: false }));
                }
            }
        }
        i += 1;
    }
}

/// The paths named in a script or workflow, outside comment lines and the lines in `skip`.
pub fn in_script(text: &str, tops: &BTreeSet<&str>, skip: &BTreeSet<usize>) -> Vec<Named> {
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let start = line.trim_start();
        if skip.contains(&(n + 1)) || start.starts_with('#') || start.starts_with("//") {
            continue;
        }
        for word in line.split(|c: char| c.is_whitespace() || "'\"`()[]=<>,;|".contains(c)) {
            out.extend(paths_in(word, tops).map(|path| Named { line: n + 1, path, include: false }));
        }
    }
    out
}

/// The part of `text` from its first segment in `tops`, cut before the folder or file that a placeholder or a
/// wildcard completes. A web address and an absolute one-segment path (`/docs`) name nothing here.
fn paths_in(text: &str, tops: &BTreeSet<&str>) -> impl Iterator<Item = String> {
    let text = text.replace('\\', "/");
    let segments: Vec<&str> = text.split('/').collect();
    let first = segments.iter().position(|segment| tops.contains(segment.trim_end_matches([':', '.'])));
    let path = first.filter(|first| !text.contains("://") && !(*first == 1 && segments.len() == 2 && segments[0].is_empty())).map(|first| {
        let whole: Vec<&str> = segments[first..].iter().copied().take_while(|s| !s.contains(['{', '*', '$', '%', '?'])).collect();
        whole.join("/").split('#').next().unwrap_or_default().trim_end_matches(['/', '.', ':']).to_string()
    });
    path.into_iter()
}

#[cfg(test)]
fn tops() -> BTreeSet<&'static str> {
    BTreeSet::from(["docs"])
}

#[cfg(test)]
fn rust(text: &str) -> Vec<(usize, String)> {
    in_rust("crates/a/src/b.rs", text, &tops()).unwrap().into_iter().map(|n| (n.line, n.path)).collect()
}

#[test]
fn rust_source_names_a_path_in_an_include_a_literal_or_a_join_chain() {
    let named = |text: &str, path: &str| assert_eq!(rust(text), [(1, path.to_string())], "{text}");
    named("const A: &str = include_str!(\"../../../docs/help/x.toml\");", "docs/help/x.toml");
    named("const A: &[u8] = include_bytes!(\"x.bin\");", "crates/a/src/x.bin");
    named("const A: &str = \"docs/adr/a.md\";", "docs/adr/a.md");
    named("const A: &str = r\"..\\..\\docs\\adr\";", "docs/adr");
    named("const A: &str = concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../../docs/adr/a.md\");", "docs/adr/a.md");
    named("fn f(r: &Path) { read(r.join(\"docs\").join(\"adr\").join(\"a.md\")); }", "docs/adr/a.md");
    named("fn f(r: &Path) { read(r.join(\"docs\").join(page)); }", "docs");
    named("fn f() { read(format!(\"docs/adr/{name}.md\")); }", "docs/adr");
    named("fn f() { m!{ [x(\"docs/a.md\")] } }", "docs/a.md");
}

#[test]
fn an_include_is_told_from_a_path_in_a_string() {
    let include = |text: &str| in_rust("crates/a/src/b.rs", text, &tops()).unwrap().iter().map(|n| n.include).collect::<Vec<_>>();
    for name in ["include_str", "include_bytes", "include"] {
        assert_eq!(include(&format!("const A: X = {name}!(\"../../../docs/adr/a.md\");")), [true], "{name}");
    }
    assert_eq!(include("const A: &str = \"docs/adr/a.md\";"), [false]);
}

#[test]
fn rust_comments_prose_and_web_addresses_name_nothing() {
    for text in [
        "// docs/adr/a.md\n/// see docs/adr/a.md\nfn f() {}",
        "/// docs/adr/a.md\nfn f() {}",
        "#![doc = \"docs/adr/a.md\"]",
        "const A: &str = \"see docs/adr/a.md\";",
        "const A: &str = \"https://example.com/docs/adr/a.md\";",
        "const A: &str = \"/docs\";",
        "const A: &str = \"mydocs/adr/a.md\";",
    ] {
        assert!(rust(text).is_empty(), "{text}");
    }
}

#[test]
fn a_script_names_a_path_as_a_word_outside_comments_and_skipped_lines() {
    let text = "# docs/adr/a.md\ncp \"$ROOT/docs/adr/b.md\" out\ncopy docs\\adr\\c.md out\nx: 'docs/adr/**'\nurl https://a.b/docs/adr\n  - 'docs/adr/d.md'\n";
    let named: Vec<_> = in_script(text, &tops(), &BTreeSet::from([6])).into_iter().map(|n| (n.line, n.path)).collect();
    assert_eq!(named, [(2, "docs/adr/b.md".to_string()), (3, "docs/adr/c.md".to_string()), (4, "docs/adr".to_string())]);
}
