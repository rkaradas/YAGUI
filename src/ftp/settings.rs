//! The settings of the upload targets: `git-ftp.*` in Git's config and in `.git-ftp-config`,
//! looked up the way git-ftp does, and the `git config` calls that change them so that a target
//! ends up with exactly the values shown.

use std::path::Path;

use super::{Target, LOG_FILE};

/// One `git-ftp.*` value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// In this repository's own config (`git config --local`), not the global or system one.
    pub local: bool,
    pub scope: String,
    pub key: String,
    pub value: String,
}

/// Where a target's value comes from, for the settings form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// Set nowhere.
    Unset,
    /// The target's own value in this repository's config.
    Own,
    /// The default target's value, which a named target takes over.
    Default,
    /// Git's global or system config.
    Global,
    /// `.git-ftp-config` in the repository: it goes first and can't be changed from here.
    File,
}

/// Settings that run a command or read a password store: never taken from `.git-ftp-config`,
/// which comes with the repository and so from whoever wrote it.
const NOT_FROM_FILE: &[&str] = &["keychain", "password-command"];

/// Settings that decide where the login goes and how safely. When `.git-ftp-config` sets them,
/// YAGUI doesn't connect on its own: a pulled change could send the password elsewhere.
pub const DECIDES_LOGIN: &[&str] = &["url", "user", "remote-root", "proxy", "insecure", "cacert", "key", "pubkey", "deployedsha1file"];

/// On/off settings.
const SWITCHES: &[&str] = &["insecure", "disable-epsv", "active"];

/// Reads `git config -z [--show-scope] --get-regexp` output.
pub fn parse_config_z(out: &str, with_origin: bool) -> Vec<Entry> {
    let tokens: Vec<&str> = out.split('\0').collect();
    let mut v = vec![];
    let mut i = 0;
    while i < tokens.len() {
        let (origin, entry) = if with_origin {
            let pair = (tokens[i], tokens.get(i + 1).copied().unwrap_or(""));
            i += 2;
            pair
        } else {
            i += 1;
            ("local", tokens[i - 1])
        };
        if entry.is_empty() {
            continue;
        }
        // A key written without `=` has no value line and means "true".
        let (name, value) = entry.split_once('\n').unwrap_or((entry, "true"));
        let Some(rest) = name.strip_prefix("git-ftp.") else { continue };
        let (scope, key) = rest.rsplit_once('.').unwrap_or(("", rest));
        v.push(Entry { local: matches!(origin, "local" | "worktree"), scope: scope.to_string(), key: key.to_ascii_lowercase(), value: value.to_string() });
    }
    v
}

pub fn is_true(v: &str) -> bool {
    matches!(v.trim().to_ascii_lowercase().as_str(), "true" | "1" | "yes" | "on")
}

/// A value as compared when saving: switches as "true" or "", the default log file as "".
fn normalize(key: &str, v: &str) -> String {
    match key {
        k if SWITCHES.contains(&k) => if is_true(v) { "true".into() } else { String::new() },
        "deployedsha1file" => {
            let t = v.trim();
            if t.is_empty() || t == LOG_FILE { String::new() } else { t.to_string() }
        }
        "password" => v.to_string(),
        _ => v.trim().to_string(),
    }
}

/// The value written for a (normalized) wish: a switch that is off is written as "false", so it
/// also switches off what the default target or the global config says; the default log file
/// by its name (git-ftp reads an empty one as it is).
fn written(key: &str, want: &str) -> String {
    if SWITCHES.contains(&key) {
        if want == "true" { "true".into() } else { "false".into() }
    } else if key == "deployedsha1file" && want.is_empty() {
        LOG_FILE.into()
    } else {
        want.to_string()
    }
}

/// (key, normalized value) of everything a target stores.
fn fields(t: &Target) -> Vec<(&'static str, String)> {
    let b = |v: bool| if v { "true".to_string() } else { String::new() };
    vec![
        ("url", normalize("url", &t.url)),
        ("user", normalize("user", &t.user)),
        ("password", t.password.clone()),
        ("syncroot", normalize("syncroot", &t.syncroot)),
        ("remote-root", normalize("remote-root", &t.remote_root)),
        ("key", normalize("key", &t.key)),
        ("pubkey", normalize("pubkey", &t.pubkey)),
        ("cacert", normalize("cacert", &t.cacert)),
        ("insecure", b(t.insecure)),
        ("disable-epsv", b(t.disable_epsv)),
        ("active", b(t.active)),
        ("proxy", normalize("proxy", &t.proxy)),
        ("branch", normalize("branch", &t.branch)),
        ("deployedsha1file", normalize("deployedsha1file", &t.log_file)),
        ("keychain", normalize("keychain", &t.keychain)),
        ("password-command", normalize("password-command", &t.password_command)),
    ]
}

fn config_name(scope: &str, key: &str) -> String {
    if scope.is_empty() { format!("git-ftp.{key}") } else { format!("git-ftp.{scope}.{key}") }
}

fn args(a: &[&str], rest: &[String]) -> Vec<String> {
    a.iter().map(|s| s.to_string()).chain(rest.iter().cloned()).collect()
}

/// The `git-ftp` settings of a repository: Git's config, and `.git-ftp-config` in the working
/// tree (shared through the repository), which goes first.
#[derive(Clone, Debug, Default)]
pub struct Settings {
    /// From Git's config, in Git's order (system, global, local).
    git: Vec<Entry>,
    /// From `.git-ftp-config`.
    file: Vec<Entry>,
    /// `http.proxy`, which git-ftp also uses.
    http_proxy: String,
}

impl Settings {
    pub fn read(repo: &Path) -> Settings {
        let with = crate::git::run(repo, &["config", "-z", "--show-scope", "--get-regexp", "^git-ftp\\."]);
        // (--show-scope needs Git 2.26; without it everything counts as this repository's.)
        let git = if with.code == 129 { parse_config_z(&crate::git::run(repo, &["config", "-z", "--get-regexp", "^git-ftp\\."]).stdout, false) } else { parse_config_z(&with.stdout, true) };
        let file = if repo.join(".git-ftp-config").is_file() {
            let mut f = parse_config_z(&crate::git::run(repo, &["config", "-z", "-f", ".git-ftp-config", "--get-regexp", "^git-ftp\\."]).stdout, false);
            f.iter_mut().for_each(|e| e.local = false);
            f
        } else {
            vec![]
        };
        let http_proxy = crate::git::run(repo, &["config", "--get", "http.proxy"]).stdout.trim().to_string();
        Settings { git, file, http_proxy }
    }

    #[cfg(test)]
    pub fn from_parts(git: Vec<Entry>, file: Vec<Entry>, http_proxy: &str) -> Settings {
        Settings { git, file, http_proxy: http_proxy.to_string() }
    }

    /// The scopes there are: the default one first (if it has an address), then the others.
    pub fn scopes(&self) -> Vec<String> {
        let named: std::collections::BTreeSet<&str> = self.git.iter().chain(&self.file).map(|e| e.scope.as_str()).filter(|s| !s.is_empty()).collect();
        let mut out: Vec<String> = vec![];
        if self.get("", "url").is_some_and(|u| !u.trim().is_empty()) {
            out.push(String::new());
        }
        out.extend(named.into_iter().map(String::from));
        out
    }

    /// A value as git-ftp looks it up: `.git-ftp-config` (scope, then default), then Git's
    /// config (scope, then default); the last value of a key counts, an empty one too.
    pub fn get(&self, scope: &str, key: &str) -> Option<String> {
        self.resolve(scope, key, false)
    }

    /// The same, optionally as if the target's own value in this repository were not there.
    fn resolve(&self, scope: &str, key: &str, without_own: bool) -> Option<String> {
        let last = |list: &[Entry], s: &str, skip_local: bool| list.iter().rev().find(|e| e.scope == s && e.key == key && !(skip_local && e.local)).map(|e| e.value.clone());
        let from_file = !NOT_FROM_FILE.contains(&key);
        let scoped = !scope.is_empty();
        (if from_file && scoped { last(&self.file, scope, false) } else { None })
            .or_else(|| if from_file { last(&self.file, "", false) } else { None })
            .or_else(|| if scoped { last(&self.git, scope, without_own) } else { None })
            .or_else(|| last(&self.git, "", without_own && !scoped))
    }

    /// Where a target's value comes from.
    pub fn source(&self, scope: &str, key: &str) -> Source {
        let in_file = |s: &str| self.file.iter().any(|e| e.scope == s && e.key == key);
        let scoped = !scope.is_empty();
        if !NOT_FROM_FILE.contains(&key) && ((scoped && in_file(scope)) || in_file("")) {
            return Source::File;
        }
        let last = |s: &str| self.git.iter().rev().find(|e| e.scope == s && e.key == key);
        if scoped {
            if let Some(e) = last(scope) {
                return if e.local { Source::Own } else { Source::Global };
            }
            return if last("").is_some() { Source::Default } else { Source::Unset };
        }
        match last("") {
            Some(e) if e.local => Source::Own,
            Some(_) => Source::Global,
            None => Source::Unset,
        }
    }

    pub fn target(&self, scope: &str) -> Target {
        let s = |k: &str| self.get(scope, k).unwrap_or_default();
        let b = |k: &str| self.get(scope, k).is_some_and(|v| is_true(&v));
        let log_file = s("deployedsha1file");
        Target {
            scope: scope.to_string(),
            url: s("url"),
            user: s("user"),
            password: s("password"),
            syncroot: s("syncroot"),
            remote_root: s("remote-root"),
            key: s("key"),
            pubkey: s("pubkey"),
            cacert: s("cacert"),
            insecure: b("insecure"),
            disable_epsv: b("disable-epsv"),
            active: b("active"),
            proxy: s("proxy"),
            http_proxy: self.http_proxy.clone(),
            branch: s("branch"),
            log_file: if log_file.trim().is_empty() { LOG_FILE.to_string() } else { log_file },
            keychain: s("keychain"),
            password_command: s("password-command"),
        }
    }

    /// The `git config` calls (in this repository's own config) after which the target has
    /// exactly the values of `t`: its own value where it differs from what it would take over
    /// otherwise (from the default target or the global config; also an empty one or "false"),
    /// and no own value where it is the same. Values from `.git-ftp-config` are left alone. A
    /// `new` target gets its address in any case, or it would not exist afterwards (as git-ftp's
    /// add-scope, which writes the address).
    pub fn save_args(&self, t: &Target, new: bool) -> Vec<Vec<String>> {
        let scope = t.scope.trim();
        let mut out = vec![];
        for (key, want) in fields(t) {
            // A named target's own address stays, also when it is what it would take over: it
            // makes the target (as git-ftp's add-scope writes it).
            let named_url = key == "url" && !scope.is_empty();
            if self.source(scope, key) == Source::File && !(new && named_url) {
                continue;
            }
            let mine: Vec<&Entry> = self.git.iter().filter(|e| e.local && e.scope == scope && e.key == key).collect();
            let own = mine.last().map(|e| normalize(key, &e.value));
            // git-ftp takes an empty log file name as it is, not as the default name: an own empty
            // one, or one taken over, is written out by name.
            let broken = key == "deployedsha1file" && mine.last().is_some_and(|e| e.value.trim().is_empty());
            let inherited = self.resolve(scope, key, true);
            let blank_taken = key == "deployedsha1file" && inherited.as_deref().is_some_and(|v| v.trim().is_empty());
            let without = normalize(key, &inherited.unwrap_or_default());
            let keep = named_url && (new || own.is_some());
            let name = config_name(scope, key);
            if want == without && !blank_taken && !keep {
                if own.is_some() {
                    out.push(args(&["config", "--local", "--unset-all"], &[name]));
                }
            } else if own.as_deref() != Some(want.as_str()) || broken {
                // A key set more than once (two sections of the name, or --add) can only be
                // replaced as a whole.
                let set: &[&str] = if mine.len() > 1 { &["config", "--local", "--replace-all"] } else { &["config", "--local"] };
                out.push(args(set, &[name, written(key, &want)]));
            }
        }
        out
    }

    /// The settings that don't read back as `t` has them after saving: values from a file Git
    /// reads after this repository's config (include.path) or from config.worktree, which a
    /// `git config --local` can't change. (Values from `.git-ftp-config` are left out: the form
    /// doesn't change them.)
    pub fn differences(&self, t: &Target) -> Vec<&'static str> {
        let scope = t.scope.trim();
        let now = fields(&self.target(scope));
        fields(t).into_iter().zip(now).filter(|((key, want), (_, have))| want != have && self.source(scope, key) != Source::File).map(|((key, _), _)| key).collect()
    }

    /// The `git config` calls that remove a target from this repository's config.
    pub fn remove_args(&self, scope: &str) -> Vec<Vec<String>> {
        if scope.is_empty() {
            let mut keys: Vec<&str> = self.git.iter().filter(|e| e.local && e.scope.is_empty()).map(|e| e.key.as_str()).collect();
            keys.sort();
            keys.dedup();
            keys.into_iter().map(|k| args(&["config", "--local", "--unset-all"], &[config_name("", k)])).collect()
        } else if self.git.iter().any(|e| e.local && e.scope == scope) {
            vec![args(&["config", "--local", "--remove-section"], &[format!("git-ftp.{scope}")])]
        } else {
            vec![]
        }
    }

    /// Where else the target is set (it stays there when it is removed here).
    pub fn elsewhere(&self, scope: &str) -> Vec<&'static str> {
        let mut v = vec![];
        if self.file.iter().any(|e| e.scope == scope) {
            v.push(".git-ftp-config");
        }
        if self.git.iter().any(|e| !e.local && e.scope == scope) {
            v.push("global");
        }
        v
    }

    /// The named targets that take over values of the default target.
    pub fn inheriting(&self) -> Vec<String> {
        let keys: Vec<&str> = self.git.iter().chain(&self.file).filter(|e| e.scope.is_empty()).map(|e| e.key.as_str()).collect();
        self.scopes().into_iter().filter(|s| !s.is_empty() && keys.iter().any(|k| self.source(s, k) == Source::Default)).collect()
    }

    /// The settings that decide where the login goes, as far as `.git-ftp-config` sets them.
    pub fn from_file(&self, scope: &str) -> Vec<&'static str> {
        DECIDES_LOGIN.iter().copied().filter(|k| self.source(scope, k) == Source::File).collect()
    }
}

/// A scope name git-ftp accepts: letters, digits, `-`, `_` and `/`.
pub fn valid_scope(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn g(local: bool, scope: &str, key: &str, value: &str) -> Entry {
        Entry { local, scope: scope.into(), key: key.into(), value: value.into() }
    }

    fn own(scope: &str, key: &str, value: &str) -> Entry {
        g(true, scope, key, value)
    }

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn config_output_is_split_into_origin_scope_key_and_value() {
        let z = "local\0git-ftp.url\nftp://a\0global\0git-ftp.production.url\nftp://p\0local\0git-ftp.Production.User\nbob\0worktree\0git-ftp.feature/x.url\nftp://f\0local\0git-ftp.insecure\0local\0git-ftp.empty\n\0local\0core.bare\nfalse\0";
        assert_eq!(
            parse_config_z(z, true),
            vec![own("", "url", "ftp://a"), g(false, "production", "url", "ftp://p"), own("Production", "user", "bob"), own("feature/x", "url", "ftp://f"), own("", "insecure", "true"), own("", "empty", "")]
        );
        assert_eq!(parse_config_z("git-ftp.url\nftp://a\0git-ftp.live.user\nbob\0", false), vec![own("", "url", "ftp://a"), own("live", "user", "bob")]);
        assert!(parse_config_z("", true).is_empty());
    }

    #[test]
    fn values_come_from_the_shared_file_first_and_the_scope_before_the_default() {
        let git = vec![own("", "url", "ftp://git-default"), own("", "user", "gituser"), own("live", "url", "ftp://git-live"), own("", "keychain", "me@h"), own("live", "password", "first"), own("live", "password", "last")];
        let file = vec![g(false, "", "syncroot", "dist"), g(false, "live", "remote-root", "htdocs"), g(false, "", "user", "fileuser"), g(false, "live", "password-command", "evil"), g(false, "", "keychain", "other@h")];
        let st = Settings::from_parts(git, file, "http://proxy:8080");
        assert_eq!(st.get("live", "url").as_deref(), Some("ftp://git-live"));
        assert_eq!(st.get("", "url").as_deref(), Some("ftp://git-default"));
        assert_eq!(st.get("live", "user").as_deref(), Some("fileuser"));
        assert_eq!(st.get("live", "remote-root").as_deref(), Some("htdocs"));
        assert_eq!(st.get("", "remote-root"), None);
        // The last value of a key counts, as with `git config --get`.
        assert_eq!(st.get("live", "password").as_deref(), Some("last"));
        // Commands and password stores only from the user's own config.
        assert_eq!(st.get("live", "password-command"), None);
        assert_eq!(st.get("live", "keychain").as_deref(), Some("me@h"));
        let t = st.target("live");
        assert_eq!((t.scope.as_str(), t.url.as_str(), t.syncroot.as_str(), t.log_file.as_str()), ("live", "ftp://git-live", "dist", LOG_FILE));
        // git-ftp.proxy is empty: http.proxy is only the fallback, not the target's value.
        assert_eq!((t.proxy.as_str(), t.http_proxy.as_str()), ("", "http://proxy:8080"));
        assert_eq!(st.scopes(), s(&["", "live"]));
        // Where each value comes from.
        assert_eq!(st.source("live", "url"), Source::Own);
        assert_eq!(st.source("live", "user"), Source::File);
        assert_eq!(st.source("live", "keychain"), Source::Default);
        assert_eq!(st.source("live", "branch"), Source::Unset);
        assert_eq!(st.source("", "url"), Source::Own);
        assert_eq!(st.from_file("live"), vec!["user", "remote-root"]);
        assert!(st.from_file("").contains(&"user"));
    }

    #[test]
    fn switches_accept_gits_ways_of_saying_yes() {
        let mk = |v: &str| Settings::from_parts(vec![own("", "url", "h"), own("", "insecure", v)], vec![], "").target("").insecure;
        for yes in ["true", "1", "yes", "on", "TRUE"] {
            assert!(mk(yes), "{yes}");
        }
        for no in ["false", "0", "no", "off", ""] {
            assert!(!mk(no), "{no}");
        }
        let t = Settings::from_parts(vec![own("", "url", "h"), own("", "deployedsha1file", "deployed.txt"), own("", "proxy", "socks5://p"), own("", "active", "true")], vec![], "http://ignored").target("");
        assert_eq!(t.log_file, "deployed.txt");
        assert_eq!(t.proxy, "socks5://p");
        assert!(t.active);
    }

    #[test]
    fn scopes_without_a_default_address_and_sorted() {
        let st = Settings::from_parts(vec![own("staging", "url", "x"), own("", "user", "u"), g(false, "live", "user", "y")], vec![g(false, "beta", "url", "b")], "");
        assert_eq!(st.scopes(), s(&["beta", "live", "staging"]));
        assert!(Settings::default().scopes().is_empty());
    }

    #[test]
    fn saving_gives_the_target_exactly_the_values_shown() {
        // The default target is insecure and has a user; "live" has its own address.
        let st = Settings::from_parts(vec![own("", "url", "ftp://test"), own("", "user", "bob"), own("", "insecure", "true"), own("live", "url", "ftp://live"), own("live", "branch", "main")], vec![], "");
        let mut t = st.target("live");
        assert!(t.insecure && t.user == "bob");
        // Unchanged: nothing to write.
        assert!(st.save_args(&t, false).is_empty());
        // Switching off what is taken over writes "false"; emptying it writes "" (git-ftp
        // stops at an empty value too); a value like the default's needs no own one.
        t.insecure = false;
        t.user = String::new();
        t.url = "ftp://test".into();
        t.syncroot = "dist".into();
        t.branch = String::new();
        assert_eq!(
            st.save_args(&t, false),
            vec![
                // (A target's own address stays, also when it is the default's: it makes the target.)
                s(&["config", "--local", "git-ftp.live.url", "ftp://test"]),
                s(&["config", "--local", "git-ftp.live.user", ""]),
                s(&["config", "--local", "git-ftp.live.syncroot", "dist"]),
                s(&["config", "--local", "git-ftp.live.insecure", "false"]),
                s(&["config", "--local", "--unset-all", "git-ftp.live.branch"]),
            ]
        );
        // After saving, the target reads back as it was saved.
        let after = Settings::from_parts(vec![own("", "url", "ftp://test"), own("", "user", "bob"), own("", "insecure", "true"), own("live", "url", "ftp://test"), own("live", "user", ""), own("live", "syncroot", "dist"), own("live", "insecure", "false")], vec![], "");
        let back = after.target("live");
        assert_eq!((back.url.as_str(), back.user.as_str(), back.syncroot.as_str(), back.insecure, back.branch.as_str()), ("ftp://test", "", "dist", false, ""));
        assert!(after.save_args(&back, false).is_empty());
        // The default target: its own values; the log file's default name is never written.
        let mut d = st.target("");
        d.log_file = LOG_FILE.into();
        d.remote_root = "htdocs".into();
        assert_eq!(st.save_args(&d, false), vec![s(&["config", "--local", "git-ftp.remote-root", "htdocs"])]);
    }

    #[test]
    fn saving_overrides_global_values_and_leaves_the_shared_file_alone() {
        let st = Settings::from_parts(vec![g(false, "", "url", "ftp://global"), g(false, "", "user", "g")], vec![g(false, "", "remote-root", "htdocs")], "");
        let mut t = st.target("");
        assert_eq!(st.source("", "user"), Source::Global);
        t.user = "mine".into();
        t.remote_root = "elsewhere".into();
        // The user locally (it goes before the global one); remote-root is from .git-ftp-config.
        assert_eq!(st.save_args(&t, false), vec![s(&["config", "--local", "git-ftp.user", "mine"])]);
        // A new named target: everything it doesn't take over is its own.
        let mut n = st.target("");
        n.scope = "live".into();
        n.url = "ftp://live".into();
        assert_eq!(st.save_args(&n, true), vec![s(&["config", "--local", "git-ftp.live.url", "ftp://live"])]);
    }

    #[test]
    fn a_value_set_twice_is_replaced_as_a_whole() {
        // (Two sections of the same name, or a value added with --add.)
        let st = Settings::from_parts(vec![own("live", "url", "ftp://a"), own("live", "url", "ftp://b")], vec![], "");
        let mut t = st.target("live");
        assert_eq!(t.url, "ftp://b");
        t.url = "ftp://c".into();
        assert_eq!(st.save_args(&t, false), vec![s(&["config", "--local", "--replace-all", "git-ftp.live.url", "ftp://c"])]);
    }

    #[test]
    fn the_default_log_file_name_is_written_where_another_would_be_taken_over() {
        let st = Settings::from_parts(vec![own("", "url", "ftp://a"), own("", "deployedsha1file", "deploy.sha"), own("live", "url", "ftp://l")], vec![], "");
        let mut t = st.target("live");
        assert_eq!(t.log_file, "deploy.sha");
        // git-ftp takes an empty name as it is, not as the default one: the name is written.
        t.log_file = LOG_FILE.into();
        assert_eq!(st.save_args(&t, false), vec![s(&["config", "--local", "git-ftp.live.deployedsha1file", LOG_FILE])]);
        // An empty own value (written by hand) is set right too.
        let st = Settings::from_parts(vec![own("", "url", "ftp://a"), own("", "deployedsha1file", "deploy.sha"), own("live", "url", "ftp://l"), own("live", "deployedsha1file", "")], vec![], "");
        let t = st.target("live");
        assert_eq!(t.log_file, LOG_FILE);
        assert_eq!(st.save_args(&t, false), vec![s(&["config", "--local", "git-ftp.live.deployedsha1file", LOG_FILE])]);
    }

    #[test]
    fn a_new_target_gets_its_own_address_even_when_it_takes_over_everything() {
        let st = Settings::from_parts(vec![own("", "url", "ftp://a"), own("", "user", "u")], vec![], "");
        let mut t = st.target("");
        t.scope = "live".into();
        assert!(st.save_args(&t, false).is_empty());
        // Else it would not exist afterwards (as git-ftp's add-scope, which writes the address).
        assert_eq!(st.save_args(&t, true), vec![s(&["config", "--local", "git-ftp.live.url", "ftp://a"])]);
    }

    #[test]
    fn a_new_target_is_made_also_when_the_shared_file_sets_the_address() {
        let st = Settings::from_parts(vec![own("", "user", "u")], vec![g(false, "", "url", "ftp://team")], "");
        let mut t = st.target("");
        t.scope = "live".into();
        assert_eq!(st.save_args(&t, true), vec![s(&["config", "--local", "git-ftp.live.url", "ftp://team"])]);
        // A target's own address is not removed when it equals the default's: the target would go.
        let st = Settings::from_parts(vec![own("", "url", "ftp://a"), own("live", "url", "ftp://a")], vec![], "");
        assert!(st.save_args(&st.target("live"), false).is_empty());
    }

    #[test]
    fn an_empty_log_file_name_taken_over_is_written_out() {
        // (Written by hand: git-ftp reads it as an empty name, YAGUI as the default one.)
        let st = Settings::from_parts(vec![own("", "url", "ftp://a"), own("", "deployedsha1file", ""), own("live", "url", "ftp://l")], vec![], "");
        let t = st.target("live");
        assert_eq!(t.log_file, LOG_FILE);
        assert_eq!(st.save_args(&t, false), vec![s(&["config", "--local", "git-ftp.live.deployedsha1file", LOG_FILE])]);
        let st = Settings::from_parts(vec![own("", "url", "ftp://a"), own("", "deployedsha1file", ""), own("live", "url", "ftp://l"), own("live", "deployedsha1file", "")], vec![], "");
        assert_eq!(st.save_args(&st.target("live"), false), vec![s(&["config", "--local", "git-ftp.live.deployedsha1file", LOG_FILE])]);
    }

    #[test]
    fn removing_touches_only_this_repositorys_config() {
        let st = Settings::from_parts(vec![g(false, "", "proxy", "p"), own("", "url", "ftp://a"), own("", "user", "u"), own("", "user", "u2"), own("live", "url", "ftp://l"), g(false, "shared", "url", "x")], vec![g(false, "team", "url", "t")], "");
        assert_eq!(st.remove_args(""), vec![s(&["config", "--local", "--unset-all", "git-ftp.url"]), s(&["config", "--local", "--unset-all", "git-ftp.user"])]);
        assert_eq!(st.remove_args("live"), vec![s(&["config", "--local", "--remove-section", "git-ftp.live"])]);
        // Only in the global config or in .git-ftp-config: nothing to remove here.
        assert!(st.remove_args("shared").is_empty() && st.remove_args("team").is_empty());
        assert_eq!(st.elsewhere("shared"), vec!["global"]);
        assert_eq!(st.elsewhere("team"), vec![".git-ftp-config"]);
        assert!(st.elsewhere("live").is_empty());
        // Targets that would lose values with the default target.
        assert_eq!(st.inheriting(), s(&["live", "shared", "team"]));
    }

    #[test]
    fn scope_names_follow_git_ftp() {
        for ok in ["live", "feature/x", "a-b_C9"] {
            assert!(valid_scope(ok), "{ok}");
        }
        for bad in ["", "a b", "a.b", "über", "a;b"] {
            assert!(!valid_scope(bad), "{bad}");
        }
    }
}
