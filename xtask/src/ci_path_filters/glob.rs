//! The part of GitHub's filter patterns the workflows use: `*`, `**` and `**/`. The published pattern table is the
//! test (`Filter pattern cheat sheet` in GitHub's workflow syntax reference).

enum Token {
    Byte(u8),
    /// `*`: any characters except `/`.
    Star,
    /// `**`: any characters.
    DoubleStar,
    /// `**/` at the start of a path segment: zero or more whole folders.
    Folders,
}

/// Whether `pattern` matches the whole of `path`. A pattern with a character this does not implement is an error, so
/// a filter written with one cannot silently match nothing.
pub fn matches(pattern: &str, path: &str) -> Result<bool, String> {
    if pattern.starts_with('!') || pattern.contains(['?', '+', '[', ']', '\\']) || pattern.contains("***") {
        return Err(format!("the pattern `{pattern}` uses more than `*` and `**`: teach xtask/src/ci_path_filters/glob.rs the rule first"));
    }
    let bytes = pattern.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let rest = &bytes[i..];
        let (token, length) = match rest {
            [b'*', b'*', b'/', ..] if i == 0 || bytes[i - 1] == b'/' => (Token::Folders, 3),
            [b'*', b'*', ..] => (Token::DoubleStar, 2),
            [b'*', ..] => (Token::Star, 1),
            _ => (Token::Byte(bytes[i]), 1),
        };
        tokens.push(token);
        i += length;
    }
    Ok(matches_from(&tokens, path.as_bytes()))
}

fn matches_from(tokens: &[Token], path: &[u8]) -> bool {
    let Some((first, rest)) = tokens.split_first() else { return path.is_empty() };
    match first {
        Token::Byte(b) => path.first() == Some(b) && matches_from(rest, &path[1..]),
        Token::Star => {
            let segment = path.iter().position(|b| *b == b'/').unwrap_or(path.len());
            (0..=segment).any(|n| matches_from(rest, &path[n..]))
        }
        Token::DoubleStar => (0..=path.len()).any(|n| matches_from(rest, &path[n..])),
        Token::Folders => matches_from(rest, path) || (0..path.len()).filter(|n| path[*n] == b'/').any(|n| matches_from(rest, &path[n + 1..])),
    }
}

/// GitHub's published examples for the characters implemented here: every path matches its pattern.
#[test]
fn githubs_published_examples_match() {
    let table: &[(&str, &[&str])] = &[
        ("*", &["README.md", "server.rb"]),
        ("**", &["all/the/files.md"]),
        ("*.js", &["app.js", "index.js"]),
        ("**.js", &["index.js", "js/index.js", "src/js/app.js"]),
        ("docs/*", &["docs/README.md", "docs/file.txt"]),
        ("docs/**", &["docs/README.md", "docs/mona/octocat.txt"]),
        ("docs/**/*.md", &["docs/README.md", "docs/mona/hello-world.md", "docs/a/markdown/file.md"]),
        ("**/docs/**", &["docs/hello.md", "dir/docs/my-file.txt", "space/docs/plan/space.doc"]),
        ("**/README.md", &["README.md", "js/README.md"]),
        ("**/*src/**", &["a/src/app.js", "my-src/code/js/app.js"]),
        ("**/*-post.md", &["my-post.md", "path/their-post.md"]),
        ("**/migrate-*.sql", &["migrate-10909.sql", "db/migrate-v1.0.sql", "db/sept/migrate-v1.sql"]),
    ];
    for (pattern, paths) in table {
        for path in *paths {
            assert_eq!(matches(pattern, path), Ok(true), "{pattern} {path}");
        }
    }
}

/// One path per rule that must not match: each fails when its rule is widened.
#[test]
fn a_pattern_matches_nothing_its_rule_leaves_out() {
    let table = [
        // `*` stays in one folder.
        ("*", "js/index.js"),
        ("*.js", "js/index.js"),
        ("docs/*", "docs/mona/octocat.txt"),
        ("docs/design/*.html", "docs/design/language/mockups/Main.html"),
        // `**` crosses folders but keeps the text around it.
        ("**.js", "src/app.jsx"),
        ("docs/**", "docs-old/README.md"),
        ("docs/**", "site/docs/README.md"),
        // `**/` is whole folders, not part of a name.
        ("docs/**/*.md", "docs/mona/octocat.txt"),
        ("docs/**/*.md", "README.md"),
        ("**/docs/**", "mydocs/hello.md"),
        ("**/README.md", "js/OLD-README.md"),
        // A pattern matches the whole path, with its case.
        ("docs/file", "docs/file.txt"),
        ("docs/*", "Docs/file.txt"),
        (".gitattributes", "xgitattributes"),
    ];
    for (pattern, path) in table {
        assert_eq!(matches(pattern, path), Ok(false), "{pattern} {path}");
    }
}

#[test]
fn the_patterns_of_this_repository_match_as_intended() {
    for path in ["a.md", "sub/a.md", "a/b/c.md"] {
        assert_eq!(matches("docs/adr/**.md", &format!("docs/adr/{path}")), Ok(true), "{path}");
    }
    assert_eq!(matches("docs/adr/**.md", "docs/adr/a.png"), Ok(false));
    for path in ["canvas.json", "chrome/canvas.json"] {
        assert_eq!(matches("docs/design/language/mockups/**/canvas.json", &format!("docs/design/language/mockups/{path}")), Ok(true), "{path}");
    }
    assert_eq!(matches("docs/design/language/mockups/**/canvas.json", "docs/design/language/mockups/my-canvas.json"), Ok(false));
}

#[test]
fn a_pattern_with_an_unimplemented_character_is_refused() {
    for pattern in ["*.jsx?", "*.md+", "[CB]at.md", "!README.md", "a\\*", "a***b"] {
        assert!(matches(pattern, "README.md").is_err_and(|e| e.contains(pattern)), "{pattern}");
    }
}
