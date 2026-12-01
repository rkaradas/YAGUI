//! What goes to the server besides Git's own list of changed files: `.git-ftp-ignore` leaves
//! files out, `.git-ftp-include` adds files Git does not track (built files, for example).

/// One line of `.git-ftp-include`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IncludeRule {
    /// `!path`: always upload this file or folder.
    Always(String),
    /// `target:source`: upload `target` whenever `source` changed.
    OnChange { target: String, source: String },
}

/// Matches like a pattern of the shell's `case`: `*` stands for any text (also across `/`), `?`
/// for one character, `[...]` for one of a set (`[!...]` or `[^...]` for none of it, ranges and
/// classes such as `[:digit:]`), and `\` takes the next character as it is.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0, 0);
    // Where the last `*` was, and how much text it has taken so far.
    let mut star: Option<(usize, usize)> = None;
    loop {
        if pi < p.len() && p[pi] == '*' {
            star = Some((pi, ti));
            pi += 1;
            continue;
        }
        if ti == t.len() {
            return p[pi..].iter().all(|&c| c == '*');
        }
        if let Some(next) = (pi < p.len()).then(|| one_char(&p, pi, t[ti])).flatten() {
            pi = next;
            ti += 1;
            continue;
        }
        // No match here: let the last `*` take one more character.
        match star {
            Some((sp, st)) => {
                pi = sp + 1;
                ti = st + 1;
                star = Some((sp, st + 1));
            }
            None => return false,
        }
    }
}

/// Whether the pattern part at `pi` (not a `*`) matches the character; then where the pattern
/// goes on.
fn one_char(p: &[char], pi: usize, c: char) -> Option<usize> {
    match p[pi] {
        '?' => Some(pi + 1),
        '\\' if pi + 1 < p.len() => (p[pi + 1] == c).then_some(pi + 2),
        '[' => match bracket(p, pi, c) {
            Some((true, next)) => Some(next),
            Some((false, _)) => None,
            // No closing `]`: a plain `[`.
            None => (c == '[').then_some(pi + 1),
        },
        x => (x == c).then_some(pi + 1),
    }
}

/// A `[...]` set at `pi`: (matches, index after the `]`), or None if it never closes.
fn bracket(p: &[char], pi: usize, c: char) -> Option<(bool, usize)> {
    let mut i = pi + 1;
    let negate = i < p.len() && (p[i] == '!' || p[i] == '^');
    if negate {
        i += 1;
    }
    let mut hit = false;
    let mut first = true;
    loop {
        let ch = *p.get(i)?;
        // A `]` right at the start belongs to the set.
        if ch == ']' && !first {
            return Some((hit != negate, i + 1));
        }
        first = false;
        if ch == '[' && p.get(i + 1) == Some(&':') {
            if let Some(end) = (i + 2..p.len().saturating_sub(1)).find(|&k| p[k] == ':' && p[k + 1] == ']') {
                let name: String = p[i + 2..end].iter().collect();
                hit |= in_class(&name, c);
                i = end + 2;
                continue;
            }
        }
        let (lo, next) = if ch == '\\' && i + 1 < p.len() { (p[i + 1], i + 2) } else { (ch, i + 1) };
        if p.get(next) == Some(&'-') && p.get(next + 1).is_some_and(|&x| x != ']') {
            let (hi, after) = if p[next + 1] == '\\' && next + 2 < p.len() { (p[next + 2], next + 3) } else { (p[next + 1], next + 2) };
            hit |= lo <= c && c <= hi;
            i = after;
        } else {
            hit |= lo == c;
            i = next;
        }
    }
}

fn in_class(name: &str, c: char) -> bool {
    match name {
        "alpha" => c.is_alphabetic(),
        "digit" => c.is_ascii_digit(),
        "alnum" => c.is_alphanumeric(),
        "upper" => c.is_uppercase(),
        "lower" => c.is_lowercase(),
        "space" => c.is_whitespace(),
        "blank" => c == ' ' || c == '\t',
        "punct" => c.is_ascii_punctuation(),
        "xdigit" => c.is_ascii_hexdigit(),
        "cntrl" => c.is_control(),
        "print" => !c.is_control(),
        "graph" => !c.is_control() && !c.is_whitespace(),
        "word" => c.is_alphanumeric() || c == '_',
        _ => false,
    }
}

/// The lines of an ignore or include file that say something: without carriage returns, empty
/// lines and lines starting with `#`.
fn rule_lines(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split('\n').filter(|l| !l.starts_with('#') && !l.trim().is_empty()).map(|l| l.replace('\r', ""))
}

/// The patterns of a `.git-ftp-ignore` file: every line except empty ones and `#` comments.
pub fn ignore_patterns(text: &str) -> Vec<String> {
    rule_lines(text).collect()
}

/// True if one of the patterns matches the whole path (relative to the repository).
pub fn ignored(patterns: &[String], path: &str) -> bool {
    patterns.iter().any(|p| glob_match(p, path))
}

/// The rules of a `.git-ftp-include` file.
pub fn include_rules(text: &str) -> Vec<IncludeRule> {
    rule_lines(text)
        .filter_map(|l| {
            let l = l.trim();
            if let Some(rest) = l.strip_prefix('!') {
                let target = rest.trim();
                return (!target.is_empty()).then(|| IncludeRule::Always(target.to_string()));
            }
            let (target, source) = l.split_once(':')?;
            let (target, source) = (target.trim(), source.trim());
            (!target.is_empty() && !source.is_empty()).then(|| IncludeRule::OnChange { target: target.to_string(), source: source.to_string() })
        })
        .collect()
}

/// A path inside the repository, with `/` between its parts, or None if it is empty, absolute,
/// goes up with `..` or has control characters (which no FTP command could carry). A `\` counts
/// as `/` on every system: some servers read it so.
pub fn safe_rel(path: &str) -> Option<String> {
    let path = path.replace('\\', "/");
    let b = path.as_bytes();
    if path.starts_with('/') || path.chars().any(char::is_control) || (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':') {
        return None;
    }
    let mut parts = vec![];
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => return None,
            p => parts.push(p),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_match_like_the_shell_case_statement() {
        // `*` also stands for folders.
        assert!(glob_match("*.txt", "a.txt"));
        assert!(glob_match("*.txt", "dir/sub/a.txt"));
        assert!(glob_match("*.txt", ".txt"));
        assert!(!glob_match("*.txt", "a.txt.bak"));
        assert!(glob_match("config/*", "config/a"));
        assert!(glob_match("config/*", "config/sub/b"));
        assert!(!glob_match("config/*", "config"));
        assert!(glob_match("*/.gitignore", "a/b/.gitignore"));
        assert!(!glob_match("*/.gitignore", ".gitignore"));
        // A plain name is the whole path, not a file of that name in a folder.
        assert!(glob_match("foobar.txt", "foobar.txt"));
        assert!(!glob_match("foobar.txt", "dir/foobar.txt"));
        assert!(glob_match("?.js", "a.js"));
        assert!(!glob_match("?.js", "ab.js"));
        assert!(glob_match("a?b", "a/b"));
        // Sets, ranges, classes, negation.
        assert!(glob_match("[abc].txt", "b.txt"));
        assert!(!glob_match("[abc].txt", "d.txt"));
        assert!(glob_match("[!abc].txt", "d.txt"));
        assert!(glob_match("[^abc].txt", "d.txt"));
        assert!(!glob_match("[!abc].txt", "a.txt"));
        assert!(glob_match("[a-c]x", "bx"));
        assert!(!glob_match("[a-c]x", "dx"));
        assert!(glob_match("[[:digit:]]*", "1abc"));
        assert!(!glob_match("[[:digit:]]*", "abc"));
        assert!(glob_match("a[]]b", "a]b"));
        // An unclosed bracket and an escaped star are plain characters.
        assert!(glob_match("a[b", "a[b"));
        assert!(glob_match("\\*.txt", "*.txt"));
        assert!(!glob_match("\\*.txt", "a.txt"));
        // Several stars, characters beyond ASCII, the empty pattern.
        assert!(glob_match("*/*/*.css", "a/b/c.css"));
        assert!(!glob_match("*/*/*.css", "a/c.css"));
        assert!(glob_match("Ü*", "Über uns.html"));
        assert!(glob_match("", ""));
        assert!(!glob_match("", "a"));
        assert!(glob_match("*", ""));
    }

    #[test]
    fn ignore_files_skip_comments_and_empty_lines() {
        let p = ignore_patterns("# leave out the docs\n*.md\r\n\r\n   \nsecret/*\n#*.txt\n");
        assert_eq!(p, vec!["*.md".to_string(), "secret/*".to_string()]);
        assert!(ignored(&p, "README.md"));
        assert!(ignored(&p, "docs/a.md"));
        assert!(ignored(&p, "secret/key.pem"));
        assert!(!ignored(&p, "index.html"));
        assert!(!ignored(&[], "README.md"));
    }

    #[test]
    fn include_files_have_always_and_on_change_rules() {
        let r = include_rules("# built files\n!VERSION.txt\ncss/style.css:scss/style.scss\r\nvendor/:composer.lock\n\nno rule here\n dist/app.js : /src/app.ts \n!\n:x\n");
        assert_eq!(
            r,
            vec![
                IncludeRule::Always("VERSION.txt".into()),
                IncludeRule::OnChange { target: "css/style.css".into(), source: "scss/style.scss".into() },
                IncludeRule::OnChange { target: "vendor/".into(), source: "composer.lock".into() },
                IncludeRule::OnChange { target: "dist/app.js".into(), source: "/src/app.ts".into() },
            ]
        );
    }

    #[test]
    fn only_paths_inside_the_repository_are_safe() {
        assert_eq!(safe_rel("a/b.txt").as_deref(), Some("a/b.txt"));
        assert_eq!(safe_rel("./a//b/").as_deref(), Some("a/b"));
        assert_eq!(safe_rel("Über uns.html").as_deref(), Some("Über uns.html"));
        for bad in ["", ".", "/etc/passwd", "../x", "a/../../x", "a/../b", "C:/x", "a\nb", "a\rDELE b"] {
            assert_eq!(safe_rel(bad), None, "{bad:?}");
        }
        // A backslash separates folders on every system: some servers read it so.
        assert_eq!(safe_rel("a\\b").as_deref(), Some("a/b"));
        assert_eq!(safe_rel("..\\x"), None);
        assert_eq!(safe_rel("a\\..\\..\\index.php"), None);
    }
}
