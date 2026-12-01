//! Git FTP: uploads to an FTP or SFTP server only what changed since the last upload.
//!
//! The server keeps the state: `.git-ftp.log` in the remote folder holds the commit that was
//! uploaded last. The settings are `git-ftp.*` in Git's config (one set per "scope", e.g.
//! `git-ftp.production.url`), `.git-ftp-ignore` leaves files out and `.git-ftp-include` adds
//! files Git does not track. These are git-ftp's files and settings, so a folder that git-ftp
//! uploaded can be updated from YAGUI and the other way round; git-ftp need not be installed.
//! YAGUI works out the files with Git and transfers them with curl.

pub mod remote;
pub mod rules;
mod settings;

pub use settings::{valid_scope, Settings, Source};

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use crate::i18n::{tr, trs};
use remote::{Conn, ConnSettings};

/// The default name of the file on the server that holds the uploaded commit.
pub const LOG_FILE: &str = ".git-ftp.log";

/// The settings of one upload target ("scope"); the empty scope is the default one
/// (`git-ftp.url` …), whose values a scope also falls back to.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Target {
    pub scope: String,
    pub url: String,
    pub user: String,
    pub password: String,
    /// Local folder whose content is uploaded (empty: the whole repository).
    pub syncroot: String,
    /// Folder on the server in front of the address's own folder.
    pub remote_root: String,
    /// SFTP: private and public key file.
    pub key: String,
    pub pubkey: String,
    /// FTPS: certificate file to check the server's certificate with.
    pub cacert: String,
    /// Don't check the server's certificate or host key.
    pub insecure: bool,
    pub disable_epsv: bool,
    /// Active FTP instead of passive (a YAGUI setting; git-ftp has only the option).
    pub active: bool,
    /// The target's own proxy (`git-ftp.proxy`).
    pub proxy: String,
    /// Git's `http.proxy`, used when the target has no proxy of its own (as git-ftp does).
    pub http_proxy: String,
    /// Only this branch may be uploaded to this target.
    pub branch: String,
    /// Name of the file on the server that holds the uploaded commit.
    pub log_file: String,
    /// macOS: the Keychain entry with the password (`account@host`).
    pub keychain: String,
    /// A command that prints the password.
    pub password_command: String,
}

// ---------------------------------------------------------------------------------------------
// What an upload does

/// What an upload changes on the server.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// The commit that is on the server afterwards.
    pub local: String,
    /// The commit the changes are counted from (None: all files).
    pub base: Option<String>,
    /// The local folder that is uploaded: "" (all) or "dir/".
    pub syncroot: String,
    /// Files to upload and to delete, as paths in the repository.
    pub upload: Vec<String>,
    pub delete: Vec<String>,
    /// Submodules that go into their own folder, with their own `.git-ftp.log`.
    pub submodules: Vec<String>,
    /// What can't be sent (with the reason): as long as there is any, nothing is uploaded, or
    /// the server would count as having it.
    pub blocked: Vec<(String, String)>,
    /// Worth knowing, not stopping anything.
    pub notes: Vec<(String, String)>,
    /// Files that go up although Git is told to overlook them (skip-worktree,
    /// assume-unchanged), with their content in the commit: compared again right before they go.
    pub watch: std::collections::BTreeMap<String, String>,
    /// The Git command that listed the files, as shown in the log.
    pub how: String,
}

impl Plan {
    /// Where a file of the repository goes, relative to the folder on the server.
    pub fn remote_name(&self, path: &str) -> String {
        path.strip_prefix(&self.syncroot).unwrap_or(path).to_string()
    }

    pub fn is_empty(&self) -> bool {
        self.upload.is_empty() && self.delete.is_empty() && self.submodules.is_empty()
    }
}

/// The first characters of a commit id, or of whatever the server's file says.
pub fn short(sha: &str) -> String {
    sha.chars().take(7).collect()
}

fn git_out(repo: &Path, args: &[&str]) -> Result<String, String> {
    let o = crate::git::run(repo, args);
    if o.ok() { Ok(o.stdout) } else { Err(format!("git {}: {}", args.join(" "), o.stderr.trim())) }
}

/// The full id of a commit, if this repository has it.
fn rev(repo: &Path, what: &str) -> Option<String> {
    let o = crate::git::run(repo, &["rev-parse", "--verify", "-q", &format!("{what}^{{commit}}")]);
    Some(o.stdout.trim().to_string()).filter(|s| o.ok() && !s.is_empty())
}

/// The server's file names a commit this repository has (only a commit id counts, never a
/// branch name or anything else the file might say).
fn known(repo: &Path, sha: &str) -> Option<String> {
    (sha.len() >= 7 && sha.chars().all(|c| c.is_ascii_hexdigit())).then(|| rev(repo, sha)).flatten()
}

fn subject(repo: &Path, sha: &str) -> String {
    crate::git::run(repo, &["log", "-1", "--format=%s", sha, "--"]).stdout.trim().to_string()
}

fn count(repo: &Path, range: &str) -> usize {
    crate::git::run(repo, &["rev-list", "--count", range]).stdout.trim().parse().unwrap_or(0)
}

/// The folder to upload as "dir/", or "" for the whole repository.
fn syncroot_prefix(s: &str) -> Result<String, String> {
    let t = s.trim();
    if t.is_empty() || t == "." || t == "./" {
        return Ok(String::new());
    }
    rules::safe_rel(t).map(|r| format!("{r}/")).ok_or_else(|| trs(format!("The folder to upload must be inside the repository: {t}"), format!("Der hochzuladende Ordner muss im Repository liegen: {t}")))
}

/// The id of the empty tree, which "nothing uploaded yet" is compared with.
fn empty_tree(repo: &Path) -> Result<String, String> {
    let o = crate::git::run_owned(Some(repo), &["hash-object".into(), "-t".into(), "tree".into(), "--stdin".into()], Some(""));
    if o.ok() { Ok(o.stdout.trim().to_string()) } else { Err(o.stderr) }
}

/// Where uploaded files may come from: the working tree, but not Git's own folders.
struct Bounds {
    root: Option<PathBuf>,
    git: Vec<PathBuf>,
}

fn bounds(repo: &Path) -> Bounds {
    let git_dir = |arg: &str| {
        let o = crate::git::run(repo, &["rev-parse", arg]);
        let s = o.stdout.trim().to_string();
        (o.ok() && !s.is_empty()).then(|| repo.join(s)).and_then(|p| std::fs::canonicalize(p).ok())
    };
    Bounds { root: std::fs::canonicalize(repo).ok(), git: [git_dir("--absolute-git-dir"), git_dir("--git-common-dir")].into_iter().flatten().collect() }
}

/// Why a file can't be uploaded, if it can't. Every path is followed to where it really leads
/// (links on the way included): only files of the working tree outside `.git` go.
fn upload_problem(repo: &Path, b: &Bounds, f: &str) -> Option<String> {
    if let Some(why) = bad_name(f) {
        return Some(why.into());
    }
    let full = repo.join(f);
    let Ok(meta) = std::fs::symlink_metadata(&full) else {
        return Some(tr("missing in the folder (sparse checkout, or a name that isn't UTF-8?)", "fehlt im Ordner (Sparse-Checkout oder ein Name, der kein UTF-8 ist?)").into());
    };
    let link = meta.file_type().is_symlink();
    let Ok(real) = std::fs::canonicalize(&full) else {
        return Some(tr("link that leads nowhere", "Verknüpfung, die ins Leere führt").into());
    };
    if b.root.as_ref().is_some_and(|r| !real.starts_with(r)) {
        return Some(tr("leads outside the repository", "führt aus dem Repository hinaus").into());
    }
    if b.git.iter().any(|g| real.starts_with(g)) {
        return Some(tr("inside Git's own folder (.git)", "in Gits eigenem Ordner (.git)").into());
    }
    if real.is_dir() {
        return Some(if link { tr("link to a folder", "Verknüpfung auf einen Ordner") } else { tr("a folder", "ein Ordner") }.into());
    }
    None
}

/// Why the folder to upload ("dir/") can't be used, if it can't: it isn't there, or it is
/// written in another letter case than in the repository. Git tells the case apart, so it would
/// find no files in it, though Windows and macOS find the folder.
fn syncroot_problem(repo: &Path, s: &str) -> Option<String> {
    if s.is_empty() {
        return None;
    }
    // As Git writes it, when Git has the folder in any letter case.
    if let Some(real) = git_folder(repo, s) {
        if real == s {
            return None;
        }
        // (Where the file system tells the case apart, a folder of its own written like this is
        // meant: built files beside Git's folder.)
        let same = match (std::fs::canonicalize(repo.join(s)), std::fs::canonicalize(repo.join(&real))) {
            (Err(_), _) => true,
            (Ok(a), Ok(b)) => a == b,
            (Ok(_), Err(_)) => false,
        };
        if same {
            return Some(trs(format!("The folder to upload is written {real} in the repository, not {s}: Git tells the letter case apart."), format!("Der hochzuladende Ordner heißt im Repository {real}, nicht {s}: Git unterscheidet Groß- und Kleinschreibung.")));
        }
    }
    // Git has no folder there: one of built files, which must be there as written.
    if !repo.join(s).is_dir() {
        return Some(trs(format!("The folder to upload doesn't exist: {s}"), format!("Der hochzuladende Ordner fehlt: {s}")));
    }
    let mut dir = repo.to_path_buf();
    let mut real: Vec<String> = vec![];
    for part in s.trim_end_matches('/').split('/') {
        let names: Vec<String> = std::fs::read_dir(&dir).ok()?.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        let name = names.iter().find(|n| *n == part).or_else(|| names.iter().find(|n| n.to_lowercase() == part.to_lowercase()))?.clone();
        dir.push(&name);
        real.push(name);
    }
    let real = format!("{}/", real.join("/"));
    (real != s).then(|| trs(format!("The folder to upload is written {real} in the repository, not {s}: Git tells the letter case apart."), format!("Der hochzuladende Ordner heißt im Repository {real}, nicht {s}: Git unterscheidet Groß- und Kleinschreibung.")))
}

/// The folder `s` ("a/b/") as Git writes it in HEAD, found part by part in any letter case (also
/// beyond ASCII, which Git's own case folding leaves alone).
fn git_folder(repo: &Path, s: &str) -> Option<String> {
    let mut real = String::new();
    for part in s.trim_end_matches('/').split('/') {
        let o = crate::git::run(repo, &["ls-tree", "-z", &format!("HEAD:{}", real.trim_end_matches('/'))]);
        if !o.ok() {
            return None;
        }
        // "mode type id", a tab, the name.
        let dirs: Vec<&str> = o.stdout.split('\0').filter_map(|e| {
            let (meta, name) = e.split_once('\t')?;
            (meta.split(' ').nth(1) == Some("tree")).then_some(name)
        }).collect();
        let lower = part.to_lowercase();
        let name = dirs.iter().find(|n| **n == part).or_else(|| dirs.iter().find(|n| n.to_lowercase() == lower))?;
        real.push_str(name);
        real.push('/');
    }
    Some(real)
}

/// Why a name must not go to the server, if it must not: a control character (no FTP command
/// could carry it), or a backslash, which some servers read as a folder separator, so the file
/// could land outside the folder.
fn bad_name(f: &str) -> Option<&'static str> {
    if f.chars().any(char::is_control) {
        Some(tr("name with a control character", "Name mit Steuerzeichen"))
    } else if f.contains('\\') {
        Some(tr("name with a backslash, which some servers read as a folder separator", "Name mit Backslash, den manche Server als Ordnertrenner lesen"))
    } else {
        None
    }
}

/// Uncommitted changes as an upload sees them: also in submodules, whatever Git is told to
/// ignore there (their changed files, or another commit checked out in them). Files Git doesn't
/// track count nowhere: they never go up.
fn dirty(repo: &Path) -> Result<bool, String> {
    let st = crate::git::run(repo, &["status", "--porcelain", "-uno", "-z", "--ignore-submodules=untracked"]);
    if st.ok() { Ok(!st.stdout.is_empty()) } else { Err(st.stderr.trim().to_string()) }
}

/// The newest entry of HEAD's reflog (with its time), which every checkout, commit or reset
/// adds. Read through Git, so any way of storing refs works.
fn reflog_last(repo: &Path) -> Option<String> {
    let o = crate::git::run(repo, &["log", "-g", "-1", "--no-show-signature", "--date=raw", "--format=%gd%x00%gs%x00%H", "HEAD", "--"]);
    let s = o.stdout.trim().to_string();
    (o.ok() && !s.is_empty()).then_some(s)
}

/// Whether HEAD's reflog has an entry newer than `before` (a checkout, commit or reset). An older
/// entry that became the newest, or none at all, only means entries expired (`git gc`).
fn newer_entry(before: Option<&str>, now: Option<&str>) -> bool {
    // "HEAD@{<seconds> <zone>}", then the message and the commit.
    let time = |e: &str| e.split_once('{').and_then(|(_, r)| r.split(' ').next()).and_then(|t| t.parse::<i64>().ok());
    match (before, now) {
        (_, None) => false,
        (None, Some(_)) => true,
        (Some(b), Some(n)) => match (time(b), time(n)) {
            (Some(tb), Some(tn)) => tn > tb || (tn == tb && n != b),
            _ => n != b,
        },
    }
}

/// How the repository was when an upload started: the files go up from the folder, so they
/// are the commit's only as long as nothing is checked out or changed there meanwhile.
struct Snapshot {
    head: String,
    /// (A checkout and back again leaves HEAD as it was, but not its reflog.)
    reflog: Option<String>,
    /// The commit on the server before the upload, where its log stays when the upload stops.
    server: String,
}

impl Snapshot {
    fn take(repo: &Path, head: &str) -> Snapshot {
        Snapshot { head: head.to_string(), reflog: reflog_last(repo), server: String::new() }
    }

    /// What changed since, if anything did.
    fn changed(&self, repo: &Path) -> Option<String> {
        let moved = newer_entry(self.reflog.as_deref(), reflog_last(repo).as_deref());
        if rev(repo, "HEAD").as_deref() != Some(self.head.as_str()) || moved {
            return Some(tr("another commit was checked out", "ein anderer Commit wurde ausgecheckt").into());
        }
        match dirty(repo) {
            Ok(false) => None,
            Ok(true) => Some(tr("files were changed", "Dateien wurden geändert").into()),
            Err(e) => Some(e),
        }
    }

    /// Err when the repository changed since: the files on the server may then be a mix of two
    /// states, so the server's log must not name the commit.
    fn still(&self, repo: &Path) -> Result<(), String> {
        let Some(why) = self.changed(repo) else { return Ok(()) };
        let at = if self.server.is_empty() { tr("empty", "leer").to_string() } else { short(&self.server) };
        Err(trs(
            format!("The repository changed during the upload ({why}), so the files on the server may be a mix of two states. The server's log stays at {at}: upload again once the folder holds the commit that should go up."),
            format!("Das Repository hat sich während des Uploads geändert ({why}), daher können die Dateien auf dem Server eine Mischung aus zwei Ständen sein. Das Log auf dem Server bleibt bei {at}: lade noch einmal hoch, sobald der Ordner den Commit hat, der hoch soll."),
        ))
    }
}

/// The commit a submodule goes up with: the one the parent's commit records for it. Its folder
/// must hold exactly that, since the files go up from there.
fn submodule_commit(repo: &Path, parent: &str, sub: &str, dir: &Path) -> Result<String, String> {
    let want = crate::git::run(repo, &["rev-parse", "--verify", "-q", &format!("{parent}:{sub}")]).stdout.trim().to_string();
    if want.is_empty() || rev(dir, "HEAD").as_deref() != Some(want.as_str()) {
        return Err(trs(
            format!("The submodule {sub} is not at the commit recorded for it ({}): run git submodule update first.", short(&want)),
            format!("Das Submodul {sub} steht nicht auf dem Commit, der dafür eingetragen ist ({}): führe zuerst git submodule update aus.", short(&want)),
        ));
    }
    if dirty(dir)? {
        return Err(trs(format!("The submodule {sub} has uncommitted changes. Commit or stash them first."), format!("Das Submodul {sub} hat nicht committete Änderungen. Committe oder stashe sie zuerst.")));
    }
    Ok(want)
}

/// The files among `files` that Git is told to overlook (skip-worktree, assume-unchanged), with
/// their content in the commit: Git's status doesn't show it when they change.
fn overlooked(repo: &Path, files: &[String], blobs: &std::collections::HashMap<String, String>) -> std::collections::BTreeMap<String, String> {
    let listed = crate::git::run(repo, &["ls-files", "-v", "-z"]);
    // "S path" for skip-worktree, a lowercase letter for assume-unchanged.
    let flagged: std::collections::HashSet<&str> = listed.stdout.split('\0').filter_map(|e| {
        let (tag, path) = e.split_once(' ')?;
        let c = tag.chars().next()?;
        (c == 'S' || c.is_ascii_lowercase()).then_some(path)
    }).collect();
    files.iter().filter(|f| flagged.contains(f.as_str())).filter_map(|f| blobs.get(f).map(|b| (f.clone(), b.clone()))).collect()
}

/// Which of these files (with their content in the commit) differ from it. A file counts as the
/// same when it gives that content with Git's conversions (line ends, filters) or without them
/// (a file committed with Windows line ends is checked out as it is).
fn differing(repo: &Path, files: &std::collections::BTreeMap<String, String>) -> Vec<String> {
    let mut left: Vec<(&String, &String)> = files.iter().collect();
    for raw in [false, true] {
        if left.is_empty() {
            break;
        }
        let mut still = vec![];
        for part in left.chunks(100) {
            let mut args = vec!["hash-object".to_string()];
            if raw {
                args.push("--no-filters".into());
            }
            args.push("--".into());
            args.extend(part.iter().map(|(f, _)| f.to_string()));
            let o = crate::git::run_owned(Some(repo), &args, None);
            let ids: Vec<&str> = o.stdout.lines().collect();
            for (i, item) in part.iter().enumerate() {
                if !o.ok() || ids.get(i).copied() != Some(item.1.as_str()) {
                    still.push(*item);
                }
            }
        }
        left = still;
    }
    left.into_iter().map(|(f, _)| f.clone()).collect()
}

/// A path that is uploaded is not deleted as well (nor one that differs only in case, the same
/// file on many servers): otherwise it would be gone after the upload.
fn drop_uploaded(delete: &mut Vec<String>, upload: &[String]) {
    let up: std::collections::HashSet<String> = upload.iter().map(|u| u.to_lowercase()).collect();
    delete.retain(|d| !up.contains(&d.to_lowercase()));
}

/// Works out what to upload for the commit `local` (whose files are in the folder): all its
/// files (`base` None), or what changed since `base`; then `.git-ftp-include` and
/// `.git-ftp-ignore`.
pub fn plan(repo: &Path, local: &str, syncroot: &str, base: Option<&str>) -> Result<Plan, String> {
    let sync = syncroot_prefix(syncroot)?;
    let spec = if sync.is_empty() { ".".to_string() } else { sync.clone() };
    let mut p = Plan { local: local.to_string(), base: base.map(String::from), syncroot: sync.clone(), ..Default::default() };
    // Each file's content in the commit, to compare the files Git is told to overlook.
    let mut blobs: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    match base {
        None => {
            p.how = format!("git ls-tree -r {} -- {spec}", short(local));
            let out = git_out(repo, &["--literal-pathspecs", "ls-tree", "-r", "-z", local, "--", &spec])?;
            for rec in out.split('\0').filter(|r| !r.is_empty()) {
                let Some((meta, path)) = rec.split_once('\t') else { continue };
                // "mode type id"
                let m: Vec<&str> = meta.split(' ').collect();
                if m.get(1) == Some(&"commit") {
                    p.submodules.push(path.into());
                } else {
                    if let Some(id) = m.get(2) {
                        blobs.insert(path.into(), id.to_string());
                    }
                    p.upload.push(path.into());
                }
            }
        }
        Some(b) => {
            p.how = format!("git diff --name-status --no-renames {}..{} -- {spec}", short(b), short(local));
            // (A submodule counts whatever Git is told to ignore: its newer commit must go up.)
            let out = git_out(repo, &["--literal-pathspecs", "diff", "--raw", "-z", "--no-abbrev", "--no-renames", "--no-ext-diff", "--ignore-submodules=none", b, local, "--", &spec])?;
            // ":old-mode new-mode old-id new-id status", then the path.
            let mut parts = out.split('\0');
            while let Some(meta) = parts.next() {
                if meta.is_empty() {
                    continue;
                }
                let Some(path) = parts.next() else { break };
                let f: Vec<&str> = meta.trim_start_matches(':').split(' ').collect();
                let (old_mode, new_mode) = (f.first().copied().unwrap_or(""), f.get(1).copied().unwrap_or(""));
                let status = f.get(4).and_then(|s| s.chars().next()).unwrap_or('M');
                if status == 'D' {
                    if old_mode == "160000" {
                        p.notes.push((path.into(), tr("submodule removed; its folder stays on the server", "Submodul entfernt; sein Ordner bleibt auf dem Server").into()));
                    } else {
                        p.delete.push(path.into());
                    }
                } else if new_mode == "160000" {
                    p.submodules.push(path.into());
                } else {
                    if let Some(id) = f.get(3) {
                        blobs.insert(path.into(), id.to_string());
                    }
                    p.upload.push(path.into());
                }
            }
        }
    }

    // .git-ftp-include: files Git doesn't track, always or when their source changed.
    let inc = rules::include_rules(&std::fs::read_to_string(repo.join(".git-ftp-include")).unwrap_or_default());
    if !inc.is_empty() {
        let against = match base {
            Some(b) => b.to_string(),
            None => empty_tree(repo)?,
        };
        for r in inc {
            let target = match r {
                rules::IncludeRule::Always(t) => t,
                rules::IncludeRule::OnChange { target, source } => {
                    // A leading "/" means from the repository's root, else from the syncroot.
                    let src = match source.strip_prefix('/') {
                        Some(s) => s.to_string(),
                        None => format!("{sync}{source}"),
                    };
                    if crate::git::run(repo, &["diff", "--quiet", "--no-ext-diff", &against, local, "--", &src]).code != 1 {
                        continue;
                    }
                    target
                }
            };
            include_target(repo, &target, &mut p, base.is_none());
        }
    }

    // .git-ftp-ignore: patterns over the whole path in the repository.
    let ign = rules::ignore_patterns(&std::fs::read_to_string(repo.join(".git-ftp-ignore")).unwrap_or_default());
    for v in [&mut p.upload, &mut p.delete, &mut p.submodules] {
        v.retain(|f| !rules::ignored(&ign, f));
        v.sort();
        v.dedup();
    }
    // Compared by their names on the server.
    let sync = p.syncroot.clone();
    let on_server = |f: &str| f.strip_prefix(sync.as_str()).unwrap_or(f).to_string();
    let uploaded: Vec<String> = p.upload.iter().map(|f| on_server(f)).collect();
    let mut kept: Vec<String> = p.delete.iter().map(|f| on_server(f)).collect();
    drop_uploaded(&mut kept, &uploaded);
    p.delete.retain(|f| kept.contains(&on_server(f)));

    // What can't be sent safely stops the upload.
    let b = bounds(repo);
    let mut blocked = std::mem::take(&mut p.blocked);
    p.upload.retain(|f| match upload_problem(repo, &b, f) {
        Some(why) => {
            blocked.push((f.clone(), why));
            false
        }
        None => true,
    });
    let watch = overlooked(repo, &p.upload, &blobs);
    let changed = differing(repo, &watch);
    if !changed.is_empty() {
        p.upload.retain(|f| !changed.contains(f));
        let why = tr("changed here, but Git is told to overlook it (skip-worktree or assume-unchanged)", "hier geändert, aber Git soll es übersehen (skip-worktree oder assume-unchanged)");
        blocked.extend(changed.iter().map(|f| (f.clone(), why.to_string())));
    }
    p.watch = watch.into_iter().filter(|(f, _)| !changed.contains(f)).collect();
    p.delete.retain(|f| match bad_name(f) {
        Some(why) => {
            blocked.push((f.clone(), why.into()));
            false
        }
        None => true,
    });
    p.submodules.retain(|s| {
        let why = bad_name(s).map(String::from).or_else(|| (!repo.join(s).join(".git").exists()).then(|| tr("submodule not checked out (git submodule update --init)", "Submodul nicht ausgecheckt (git submodule update --init)").into()));
        if let Some(why) = why {
            blocked.push((s.clone(), why));
            return false;
        }
        true
    });
    blocked.sort();
    p.blocked = blocked;
    Ok(p)
}

/// A file or folder of `.git-ftp-include`: a folder brings all its files; a file that is gone
/// is deleted on the server (a folder is not; and nothing is deleted when all files go up).
fn include_target(repo: &Path, target: &str, p: &mut Plan, all: bool) {
    let folder = target.ends_with('/');
    let Some(rel) = rules::safe_rel(target) else {
        p.blocked.push((target.into(), tr("in .git-ftp-include, but not inside the repository", "in .git-ftp-include, aber nicht im Repository").into()));
        return;
    };
    match std::fs::symlink_metadata(repo.join(&rel)) {
        Ok(m) if m.is_dir() => walk(&repo.join(&rel), &rel, &mut p.upload),
        Ok(_) => p.upload.push(rel),
        Err(_) if folder => {}
        Err(_) if all => p.notes.push((rel, tr("in .git-ftp-include, but not there", "in .git-ftp-include, aber nicht vorhanden").into())),
        Err(_) => p.delete.push(rel),
    }
}

fn walk(dir: &Path, rel: &str, out: &mut Vec<String>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name == ".git" {
            continue;
        }
        let r = format!("{rel}/{name}");
        match e.file_type() {
            Ok(t) if t.is_dir() => walk(&e.path(), &r, out),
            Ok(_) => out.push(r),
            Err(_) => {}
        }
    }
}

/// What an upload starts from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// What changed since the commit on the server (`git ftp push`).
    Push,
    /// Every file, also when the server has a commit (`git ftp push --all`).
    All,
    /// Every file, the first time; refused when the server has a commit (`git ftp init`).
    Init,
    /// No files: only note the current commit on the server (`git ftp catchup`).
    Catchup,
}

#[derive(Clone, Debug, Default)]
pub struct RunOpts {
    /// Only say what would be done.
    pub dry_run: bool,
    /// The commit the dialog found on the server: if there is another one now, nothing is done.
    pub expect: Option<Option<String>>,
    /// The commit the dialog showed as the one to upload: if HEAD moved since, nothing is done.
    pub local: Option<String>,
    /// Count the changes from this commit instead of the server's (git-ftp's `--commit`).
    pub base: Option<String>,
    /// Don't run the `pre-ftp-push` hook.
    pub no_verify: bool,
}

/// Why the server could not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnErr {
    /// The server refused the user name or password.
    Login(String),
    /// Anything else (no connection, certificate, curl missing, …).
    Other(String),
}

impl ConnErr {
    pub fn text(&self) -> &str {
        match self {
            ConnErr::Login(s) | ConnErr::Other(s) => s,
        }
    }
}

/// What the dialog shows before anything is uploaded.
#[derive(Clone, Debug)]
pub struct Check {
    /// HEAD and its subject.
    pub local: String,
    pub subject: String,
    /// The current branch ("" when detached).
    pub branch: String,
    /// Reasons nothing can be uploaded right now (uncommitted changes, …).
    pub problems: Vec<String>,
    /// The address as shown.
    pub address: String,
    /// The commit noted on the server (None: nothing uploaded yet).
    pub server: Result<Option<String>, ConnErr>,
    /// The server's commit is not in this repository.
    pub unknown: bool,
    pub server_subject: String,
    /// Commits here that the server doesn't have yet.
    pub behind: usize,
    /// Commits on the server that aren't here: uploading would go back to an older state.
    pub ahead: usize,
    /// The server has HEAD already.
    pub up_to_date: bool,
    /// What an upload would do: the changes, or all files when nothing is on the server yet.
    pub plan: Option<Result<Plan, String>>,
}

/// Reasons nothing can be uploaded right now.
pub fn problems(repo: &Path, t: &Target) -> Vec<String> {
    let mut v: Vec<String> = vec![];
    if t.url.trim().is_empty() {
        v.push(tr("No server address is set.", "Es ist keine Serveradresse eingestellt.").into());
    } else if let Err(e) = remote::parse_url(&t.url, &t.remote_root) {
        v.push(e);
    }
    if rev(repo, "HEAD").is_none() {
        v.push(tr("This repository has no commit yet.", "Dieses Repository hat noch keinen Commit.").into());
    }
    match dirty(repo) {
        Err(e) => v.push(e),
        Ok(true) => v.push(tr(
            "There are uncommitted changes (also in submodules). The files are uploaded as they are in the folder, so commit or stash the changes first.",
            "Es gibt nicht committete Änderungen (auch in Submodulen). Hochgeladen werden die Dateien, wie sie im Ordner liegen; committe oder stashe die Änderungen also zuerst.",
        ).into()),
        Ok(false) => {}
    }
    let want = t.branch.trim();
    if !want.is_empty() {
        let cur = crate::git::run(repo, &["symbolic-ref", "--short", "-q", "HEAD"]).stdout.trim().to_string();
        if cur != want {
            let on = if cur.is_empty() { tr("a detached HEAD", "einem losgelösten HEAD").to_string() } else { cur };
            v.push(trs(format!("This target takes only the branch {want}; you are on {on}."), format!("Dieses Ziel nimmt nur den Branch {want}; du bist auf {on}.")));
        }
    }
    match syncroot_prefix(&t.syncroot) {
        Err(e) => v.push(e),
        Ok(s) => v.extend(syncroot_problem(repo, &s)),
    }
    if rules::safe_rel(t.log_file.trim()).is_none() {
        v.push(trs(format!("The log file must be a file in the server's folder, not {}.", t.log_file), format!("Die Log-Datei muss eine Datei im Ordner auf dem Server sein, nicht {}.", t.log_file)));
    }
    v
}

fn run_password_command(repo: &Path, cmd: &str, cancel: &AtomicBool) -> Result<String, ConnErr> {
    let bash = if cfg!(windows) { remote::git_root().map(|r| r.join("bin").join("bash.exe")).filter(|p| p.is_file()).map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|| "bash".into()) } else { "bash".into() };
    let mut c = crate::git::base_command(&bash, Some(repo));
    c.args(["-c", cmd]);
    let p = remote::exec(c, vec![], cancel, |_| {}).map_err(|e| ConnErr::Other(format!("bash: {e}")))?;
    if p.code != 0 {
        return Err(ConnErr::Other(trs(format!("The password command failed: {}", p.err), format!("Der Passwort-Befehl ist gescheitert: {}", p.err))));
    }
    Ok(String::from_utf8_lossy(&p.out).trim_end_matches(['\n', '\r']).to_string())
}

/// macOS: the password of an Internet password entry in the Keychain.
fn keychain_password(entry: &str, host: &str) -> Result<String, ConnErr> {
    let (account, server) = match entry.split_once('@') {
        Some((a, h)) => (a.to_string(), h.to_string()),
        None => (entry.to_string(), host.split(':').next().unwrap_or(host).to_string()),
    };
    let o = std::process::Command::new("/usr/bin/security").args(["find-internet-password", "-a", &account, "-s", &server, "-w"]).output().map_err(|e| ConnErr::Other(e.to_string()))?;
    if !o.status.success() {
        return Err(ConnErr::Other(trs(format!("No password in the Keychain for {account} @ {server}."), format!("Kein Passwort im Schlüsselbund für {account} @ {server}."))));
    }
    Ok(String::from_utf8_lossy(&o.stdout).trim_end_matches(['\n', '\r']).to_string())
}

/// The login for a target. The password typed in the dialog goes first, then the password
/// command, the macOS Keychain, the settings and the address (git-ftp's order).
pub fn connect(repo: &Path, t: &Target, typed: &str, cancel: &AtomicBool) -> Result<Conn, ConnErr> {
    let (remote, login) = remote::parse_url(&t.url, &t.remote_root).map_err(ConnErr::Other)?;
    let user = if t.user.trim().is_empty() { login.user.clone().unwrap_or_default() } else { t.user.trim().to_string() };
    let password = if !typed.is_empty() {
        typed.to_string()
    } else if !t.password_command.trim().is_empty() {
        run_password_command(repo, &t.password_command, cancel)?
    } else if !t.keychain.trim().is_empty() && cfg!(target_os = "macos") {
        keychain_password(t.keychain.trim(), &remote.host)?
    } else if !t.password.is_empty() {
        t.password.clone()
    } else {
        login.password.unwrap_or_default()
    };
    let proxy = if t.proxy.trim().is_empty() { &t.http_proxy } else { &t.proxy };
    Conn::new(remote, &ConnSettings { user: &user, password: &password, key: &t.key, pubkey: &t.pubkey, cacert: &t.cacert, insecure: t.insecure, active: t.active, disable_epsv: t.disable_epsv, proxy, log_file: &t.log_file })
}

/// Reads the state of the server and works out what an upload would do.
pub fn check(repo: &Path, t: &Target, typed_password: &str, cancel: &AtomicBool) -> Check {
    let local = rev(repo, "HEAD").unwrap_or_default();
    let mut c = Check {
        subject: if local.is_empty() { String::new() } else { subject(repo, &local) },
        branch: crate::git::run(repo, &["symbolic-ref", "--short", "-q", "HEAD"]).stdout.trim().to_string(),
        problems: problems(repo, t),
        address: remote::mask_url(&t.url),
        server: Ok(None),
        unknown: false,
        server_subject: String::new(),
        behind: 0,
        ahead: 0,
        up_to_date: false,
        plan: None,
        local,
    };
    let conn = match connect(repo, t, typed_password, cancel) {
        Ok(x) => x,
        Err(e) => {
            c.server = Err(e);
            return c;
        }
    };
    c.address = conn.remote.display(&conn.user);
    c.server = conn.read_deployed(cancel);
    if c.local.is_empty() {
        return c;
    }
    match &c.server {
        Ok(Some(d)) => match known(repo, d) {
            Some(full) => {
                c.server_subject = subject(repo, &full);
                c.behind = count(repo, &format!("{full}..{}", c.local));
                c.ahead = count(repo, &format!("{}..{full}", c.local));
                c.up_to_date = full == c.local;
                if !c.up_to_date {
                    c.plan = Some(plan(repo, &c.local, &t.syncroot, Some(&full)));
                }
            }
            None => {
                c.unknown = true;
                c.plan = Some(plan(repo, &c.local, &t.syncroot, None));
            }
        },
        Ok(None) => c.plan = Some(plan(repo, &c.local, &t.syncroot, None)),
        Err(_) => {}
    }
    c
}

/// Writes the plan to the log: the numbers, and every file for a dry run.
fn describe(p: &Plan, list: bool, log: &dyn Fn(&str)) {
    log(&format!("> {}", p.how));
    let subs = if p.submodules.is_empty() { String::new() } else { trs(format!(", {} submodule(s)", p.submodules.len()), format!(", {} Submodul(e)", p.submodules.len())) };
    log(&trs(format!("{} file(s) to upload, {} to delete{subs}.", p.upload.len(), p.delete.len()), format!("{} Datei(en) hochzuladen, {} zu löschen{subs}.", p.upload.len(), p.delete.len())));
    if list {
        for f in &p.upload {
            log(&format!("  + {f}"));
        }
        for f in &p.delete {
            log(&format!("  − {f}"));
        }
        for s in &p.submodules {
            log(&trs(format!("  + {s} (submodule)"), format!("  + {s} (Submodul)")));
        }
    }
    for (f, why) in &p.notes {
        log(&format!("  · {f}: {why}"));
    }
}

/// Why nothing is uploaded when files can't be sent.
fn blocked_error(p: &Plan) -> String {
    let list: Vec<String> = p.blocked.iter().map(|(f, why)| format!("  {f}: {why}")).collect();
    trs(
        format!("These can't be uploaded, so nothing was uploaded (the server would count as having them):\n{}\nLeave them out with .git-ftp-ignore, or set them right.", list.join("\n")),
        format!("Diese lassen sich nicht hochladen, daher wurde nichts hochgeladen (der Server würde sonst als vollständig gelten):\n{}\nLass sie mit .git-ftp-ignore weg oder bring sie in Ordnung.", list.join("\n")),
    )
}

fn overlooked_changed() -> &'static str {
    tr("changed during the upload, and Git is told to overlook it", "während des Uploads geändert, und Git soll es übersehen")
}

/// Why an upload stopped half-way (the server's log stays as it was).
fn stopped_error(bad: &[String]) -> String {
    trs(
        format!("These can't be uploaded any more, so the upload stopped (the server's log was left as it was):\n{}", bad.join("\n")),
        format!("Diese lassen sich nicht mehr hochladen, daher wurde der Upload angehalten (das Log auf dem Server blieb, wie es war):\n{}", bad.join("\n")),
    )
}

/// Uploads, deletes, then the submodules (a folder that became a submodule loses the files it
/// had before, then gets the submodule's). Right before each part goes up, the folder must still
/// hold the commit and every file must still be one that may go, or it stops. Returns how many
/// files went up and were deleted.
fn deploy(repo: &Path, conn: &Conn, p: &Plan, all: bool, snap: &Snapshot, log: &dyn Fn(&str), cancel: &AtomicBool) -> Result<(usize, usize), String> {
    let files: Vec<(String, String)> = p.upload.iter().map(|f| (f.clone(), p.remote_name(f))).collect();
    let b = bounds(repo);
    let ready = |part: &[(String, String)]| -> Result<(), String> {
        snap.still(repo)?;
        let mut bad: Vec<String> = part.iter().filter_map(|(f, _)| upload_problem(repo, &b, f).map(|why| format!("  {f}: {why}"))).collect();
        // (Git's status doesn't show these when they change.)
        let watched: std::collections::BTreeMap<String, String> = part.iter().filter_map(|(f, _)| p.watch.get(f).map(|id| (f.clone(), id.clone()))).collect();
        bad.extend(differing(repo, &watched).into_iter().map(|f| format!("  {f}: {}", overlooked_changed())));
        if bad.is_empty() { Ok(()) } else { Err(stopped_error(&bad)) }
    };
    if !files.is_empty() {
        conn.upload(repo, &files, &ready, log, cancel)?;
        // ... and once more after they went: one may have changed while its part was going up.
        let moved: Vec<String> = differing(repo, &p.watch).into_iter().map(|f| format!("  {f}: {}", overlooked_changed())).collect();
        if !moved.is_empty() {
            return Err(stopped_error(&moved));
        }
    }
    let names: Vec<String> = p.delete.iter().map(|f| p.remote_name(f)).collect();
    if !names.is_empty() {
        snap.still(repo)?;
    }
    conn.delete(&names, log, cancel)?;
    let mut n = (files.len(), names.len());
    for s in &p.submodules {
        // Its folder had files of this repository, deleted just now: all the submodule's files
        // go up again, whatever its log on the server says (it may be older than the deletes).
        let inside = format!("{}/", s.to_lowercase());
        let whole = all || p.delete.iter().any(|d| d.to_lowercase().starts_with(&inside));
        let (u, d) = deploy_submodule(repo, conn, p, s, whole, log, cancel)?;
        n = (n.0 + u, n.1 + d);
    }
    Ok(n)
}

/// The submodule's own settings (its folder to upload and log file name), if it has any.
fn submodule_conn(repo: &Path, conn: &Conn, p: &Plan, sub: &str) -> Result<(PathBuf, Target, Conn), String> {
    let dir = repo.join(sub);
    let t = Settings::read(&dir).target("");
    if rules::safe_rel(t.log_file.trim()).is_none() {
        return Err(trs(format!("The submodule {sub} names a log file outside its folder: {}", t.log_file), format!("Das Submodul {sub} nennt eine Log-Datei außerhalb seines Ordners: {}", t.log_file)));
    }
    let c = conn.for_folder(conn.remote.sub(&p.remote_name(sub)), &t.log_file);
    Ok((dir, t, c))
}

/// A submodule goes into its folder with its own `.git-ftp.log`: its changes since then, or all
/// its files the first time (and when all files are uploaded).
fn deploy_submodule(repo: &Path, conn: &Conn, p: &Plan, sub: &str, all: bool, log: &dyn Fn(&str), cancel: &AtomicBool) -> Result<(usize, usize), String> {
    let (dir, t, c) = submodule_conn(repo, conn, p, sub)?;
    if let Some(e) = syncroot_prefix(&t.syncroot).map(|s| syncroot_problem(&dir, &s)).unwrap_or_else(Some) {
        return Err(trs(format!("The submodule {sub}: {e}"), format!("Das Submodul {sub}: {e}")));
    }
    log(&trs(format!("Submodule {sub} → {}", c.remote.display(&c.user)), format!("Submodul {sub} → {}", c.remote.display(&c.user))));
    let local = submodule_commit(repo, &p.local, sub, &dir)?;
    let mut snap = Snapshot::take(&dir, &local);
    let deployed = c.read_deployed(cancel).map_err(|e| e.text().to_string())?;
    snap.server = deployed.clone().unwrap_or_default();
    let sp = match deployed.as_deref().and_then(|d| known(&dir, d)) {
        _ if all => plan(&dir, &local, &t.syncroot, None)?,
        Some(full) if full == local => {
            log(tr("  up to date", "  aktuell"));
            return Ok((0, 0));
        }
        Some(full) => plan(&dir, &local, &t.syncroot, Some(&full))?,
        None => plan(&dir, &local, &t.syncroot, None)?,
    };
    if !sp.blocked.is_empty() {
        return Err(blocked_error(&sp));
    }
    describe(&sp, false, log);
    let n = deploy(&dir, &c, &sp, all, &snap, log, cancel)?;
    snap.still(&dir)?;
    c.write_deployed(&local, log, cancel)?;
    Ok(n)
}

/// Catchup for the submodules: where each notes the commit the parent's commit records for it.
/// All are worked out before anything is written, so a submodule that can't be noted stops it
/// before the parent's log changes.
fn catchup_list(repo: &Path, local: &str, conn: &Conn, syncroot: &str, log: &dyn Fn(&str), out: &mut Vec<(Conn, String)>) -> Result<(), String> {
    let all = plan(repo, local, syncroot, None)?;
    for (f, why) in all.blocked.iter().filter(|(f, _)| !all.upload.contains(f)) {
        if why.contains("git submodule") {
            log(&trs(format!("  left out: {f} ({why})"), format!("  ausgelassen: {f} ({why})")));
        }
    }
    for s in &all.submodules {
        let (dir, t, c) = submodule_conn(repo, conn, &all, s)?;
        let sub = crate::git::run(repo, &["rev-parse", "--verify", "-q", &format!("{local}:{s}")]).stdout.trim().to_string();
        if sub.is_empty() {
            return Err(trs(format!("The submodule {s} has no commit."), format!("Das Submodul {s} hat keinen Commit.")));
        }
        catchup_list(&dir, &sub, &c, &t.syncroot, log, out)?;
        out.push((c, sub));
    }
    Ok(())
}

/// The hook file, where Git looks for hooks (`core.hooksPath` or the hooks folder).
fn hook_file(repo: &Path, name: &str) -> Option<PathBuf> {
    let custom = crate::git::run(repo, &["config", "--get", "core.hooksPath"]).stdout.trim().to_string();
    let dir = if custom.is_empty() { repo.join(crate::git::run(repo, &["rev-parse", "--git-path", "hooks"]).stdout.trim()) } else { repo.join(remote::expand_home(&custom)) };
    let f = dir.join(name);
    f.is_file().then_some(f)
}

/// Runs a hook as git-ftp does: the file itself, through the shell, so a script without a "#!"
/// line runs too (on Windows Git's shell, which also reads the "#!" line). Ok(true) if there is
/// none or it succeeded.
fn run_hook(repo: &Path, name: &str, args: &[String], input: Vec<u8>, log: &dyn Fn(&str), cancel: &AtomicBool) -> Result<bool, String> {
    let Some(file) = hook_file(repo, name) else { return Ok(true) };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // As Git does: a hook that may not be run is left out.
        if std::fs::metadata(&file).map(|m| m.permissions().mode() & 0o111 == 0).unwrap_or(true) {
            log(&trs(format!("  The {name} hook is not executable and was left out."), format!("  Der Hook {name} ist nicht ausführbar und wurde ausgelassen.")));
            return Ok(true);
        }
    }
    let sh = if cfg!(windows) {
        let root = remote::git_root().ok_or_else(|| tr("Git for Windows' shell was not found to run the hook.", "Die Shell von Git for Windows wurde nicht gefunden, um den Hook auszuführen.").to_string())?;
        ["bin/sh.exe", "usr/bin/sh.exe"].iter().map(|p| root.join(p)).find(|p| p.is_file()).ok_or_else(|| tr("Git for Windows' shell was not found to run the hook.", "Die Shell von Git for Windows wurde nicht gefunden, um den Hook auszuführen.").to_string())?
    } else {
        PathBuf::from("/bin/sh")
    };
    log(&trs(format!("> hook {name}"), format!("> Hook {name}")));
    let mut c = crate::git::base_command(&sh.to_string_lossy(), Some(repo));
    c.arg("-c").arg("\"$0\" \"$@\"").arg(file.to_string_lossy().replace('\\', "/")).args(args);
    let show = |l: &str| log(&format!("  {l}"));
    let p = remote::exec(c, input, cancel, show)?;
    for l in p.err.lines() {
        show(l);
    }
    Ok(p.code == 0)
}

/// Uploads (or only notes the commit, for Catchup). Writes what it does to `log`; returns a
/// summary, or why it stopped.
pub fn run(repo: &Path, t: &Target, typed_password: &str, action: Action, o: &RunOpts, log: &dyn Fn(&str), cancel: &AtomicBool) -> Result<String, String> {
    let probs = problems(repo, t);
    if !probs.is_empty() {
        return Err(probs.join("\n"));
    }
    let local = rev(repo, "HEAD").ok_or_else(|| tr("This repository has no commit yet.", "Dieses Repository hat noch keinen Commit.").to_string())?;
    if o.local.as_ref().is_some_and(|l| *l != local) {
        return Err(tr("The repository changed since it was checked (a new commit or another branch). Check again.", "Das Repository hat sich seit der Prüfung geändert (ein neuer Commit oder ein anderer Branch). Prüfe noch einmal.").into());
    }
    // From here on the folder must keep holding this commit: its files are what goes up.
    let mut snap = Snapshot::take(repo, &local);
    let conn = connect(repo, t, typed_password, cancel).map_err(|e| e.text().to_string())?;
    log(&trs(format!("Server: {}", conn.remote.display(&conn.user)), format!("Server: {}", conn.remote.display(&conn.user))));
    let proxy = conn.shown_proxy();
    if !proxy.is_empty() {
        log(&trs(format!("Proxy: {proxy} (as a tunnel)"), format!("Proxy: {proxy} (als Tunnel)")));
    }
    let deployed = match &o.base {
        Some(b) => Some(b.clone()),
        None => {
            log(&trs(format!("Reading {} …", conn.log_file), format!("Lese {} …", conn.log_file)));
            conn.read_deployed(cancel).map_err(|e| e.text().to_string())?
        }
    };
    match &deployed {
        Some(d) => log(&trs(format!("On the server: {}", short(d)), format!("Auf dem Server: {}", short(d)))),
        None => log(tr("On the server: nothing uploaded yet", "Auf dem Server: noch nichts hochgeladen")),
    }
    if let (Some(exp), None) = (&o.expect, &o.base) {
        if *exp != deployed {
            return Err(tr("The server changed since it was checked (someone else uploaded?). Check again.", "Der Server hat sich seit der Prüfung geändert (hat jemand anderes hochgeladen?). Prüfe noch einmal.").into());
        }
    }
    snap.server = deployed.clone().unwrap_or_default();
    let plan = match action {
        Action::Catchup => {
            if o.dry_run {
                return Ok(trs(format!("Dry run: {} would be noted on the server.", short(&local)), format!("Probelauf: {} würde auf dem Server eingetragen.", short(&local))));
            }
            let mut subs = vec![];
            catchup_list(repo, &local, &conn, &t.syncroot, log, &mut subs)?;
            conn.write_deployed(&local, log, cancel)?;
            for (c, sha) in &subs {
                c.write_deployed(sha, log, cancel)?;
            }
            return Ok(trs(format!("The server now counts as being at {}; no files were transferred.", short(&local)), format!("Der Server gilt jetzt als auf {}; es wurden keine Dateien übertragen.", short(&local))));
        }
        Action::Init => {
            if let Some(d) = &deployed {
                return Err(trs(format!("The server has commit {} already: upload the changes instead.", short(d)), format!("Der Server hat schon den Commit {}: lade stattdessen die Änderungen hoch.", short(d))));
            }
            plan(repo, &local, &t.syncroot, None)?
        }
        Action::All => plan(repo, &local, &t.syncroot, None)?,
        Action::Push => match &deployed {
            None => {
                return Err(tr(
                    "Nothing has been uploaded to this folder yet (there is no .git-ftp.log): start with the first upload of all files.",
                    "In diesen Ordner wurde noch nichts hochgeladen (es gibt keine .git-ftp.log): beginne mit dem ersten Upload aller Dateien.",
                ).into())
            }
            Some(d) => match known(repo, d) {
                None => {
                    return Err(trs(
                        format!("The server has commit {}, which this repository doesn't have (another branch, or rewritten history?). Upload all files instead.", short(d)),
                        format!("Der Server hat den Commit {}, den dieses Repository nicht kennt (anderer Branch oder umgeschriebene Geschichte?). Lade stattdessen alle Dateien hoch.", short(d)),
                    ))
                }
                Some(full) if full == local => {
                    let msg = trs(format!("Nothing to upload: the server is at {} already.", short(&local)), format!("Nichts hochzuladen: der Server ist schon auf {}.", short(&local)));
                    log(&msg);
                    return Ok(msg);
                }
                Some(full) => plan(repo, &local, &t.syncroot, Some(&full))?,
            },
        },
    };
    describe(&plan, o.dry_run, log);
    if !plan.blocked.is_empty() {
        return Err(blocked_error(&plan));
    }
    if o.dry_run {
        return Ok(tr("Dry run: nothing was changed on the server.", "Probelauf: auf dem Server wurde nichts geändert.").into());
    }
    let who = if t.scope.is_empty() { conn.remote.host.clone() } else { t.scope.clone() };
    let before = deployed.clone().unwrap_or_default();
    if !o.no_verify {
        let mut input = vec![];
        for f in &plan.upload {
            input.extend_from_slice(format!("A {f}\0").as_bytes());
        }
        for f in &plan.delete {
            input.extend_from_slice(format!("D {f}\0").as_bytes());
        }
        if !run_hook(repo, "pre-ftp-push", &[who.clone(), conn.hook_url(), local.clone(), before.clone()], input, log, cancel)? {
            return Err(tr("The pre-ftp-push hook stopped the upload.", "Der Hook pre-ftp-push hat den Upload gestoppt.").into());
        }
    }
    let (up, del) = deploy(repo, &conn, &plan, matches!(action, Action::All | Action::Init), &snap, log, cancel)?;
    snap.still(repo)?;
    conn.write_deployed(&local, log, cancel)?;
    // Only a notification: its result changes nothing.
    let _ = run_hook(repo, "post-ftp-push", &[who, conn.hook_url(), local.clone(), before], vec![], log, cancel);
    Ok(trs(
        format!("Done: {up} file(s) uploaded, {del} deleted. The server is at {} now.", short(&local)),
        format!("Fertig: {up} Datei(en) hochgeladen, {del} gelöscht. Der Server ist jetzt auf {}.", short(&local)),
    ))
}

#[cfg(test)]
mod fake;

#[cfg(test)]
mod upload_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_ids_cut_characters_not_bytes() {
        assert_eq!(short("0123456789abcdef"), "0123456");
        assert_eq!(short("ÄÄÄÄÄÄÄÄ"), "ÄÄÄÄÄÄÄ");
        assert_eq!(short("abc"), "abc");
    }

    #[test]
    fn the_folder_to_upload_is_written_as_in_the_repository() {
        let dir = std::env::temp_dir().join(format!("yagui-ftp-case-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("dist").join("app")).unwrap();
        assert_eq!(syncroot_problem(&dir, ""), None);
        assert_eq!(syncroot_problem(&dir, "dist/app/"), None);
        assert!(syncroot_problem(&dir, "build/").is_some());
        // Git tells the letter case apart: it would find no files in "Dist" (a file system that
        // doesn't would still find the folder).
        let p = syncroot_problem(&dir, "Dist/App/").unwrap();
        if dir.join("Dist").is_dir() {
            assert!(p.contains("dist/app/"), "{p}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tidying_up_old_reflog_entries_is_no_change() {
        let dir = std::env::temp_dir().join(format!("yagui-ftp-reflog-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str], date: Option<&str>| {
            let mut c = crate::git::git_command(Some(&dir), &args.iter().map(|s| s.to_string()).collect::<Vec<_>>());
            if let Some(d) = date {
                c.env("GIT_COMMITTER_DATE", d).env("GIT_AUTHOR_DATE", d);
            }
            assert!(c.output().unwrap().status.success(), "{args:?}");
        };
        for a in [&["init", "-q"][..], &["config", "user.name", "T"], &["config", "user.email", "t@example.invalid"], &["config", "commit.gpgsign", "false"]] {
            git(a, None);
        }
        git(&["commit", "-q", "--allow-empty", "-m", "old"], Some("2020-01-01T12:00:00"));
        git(&["commit", "-q", "--allow-empty", "-m", "new"], None);
        let head = rev(&dir, "HEAD").unwrap();
        let snap = Snapshot::take(&dir, &head);
        // What `git gc` does now and then (also after a fetch while an upload runs).
        git(&["reflog", "expire", "--expire=90.days.ago", "--all"], None);
        assert_eq!(snap.changed(&dir), None);
        // Also when HEAD didn't move for so long that every entry goes.
        git(&["reflog", "expire", "--expire=now", "--all"], None);
        assert_eq!(snap.changed(&dir), None);
        // A checkout and back again is a change.
        git(&["checkout", "-q", "HEAD~1"], None);
        git(&["checkout", "-q", "-"], None);
        assert!(snap.changed(&dir).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_checkout_and_back_shows_also_without_a_reflog_file() {
        // reftable (Git 2.45 and newer) keeps the reflog in tables, not in logs/HEAD.
        let dir = std::env::temp_dir().join(format!("yagui-ftp-reftable-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str]| crate::git::run(&dir, args);
        if !git(&["init", "-q", "--ref-format=reftable"]).ok() {
            return;
        }
        for a in [&["config", "user.name", "T"][..], &["config", "user.email", "t@example.invalid"], &["config", "commit.gpgsign", "false"]] {
            assert!(git(a).ok());
        }
        assert!(git(&["commit", "-q", "--allow-empty", "-m", "one"]).ok());
        assert!(git(&["commit", "-q", "--allow-empty", "-m", "two"]).ok());
        let snap = Snapshot::take(&dir, &rev(&dir, "HEAD").unwrap());
        assert_eq!(snap.changed(&dir), None);
        assert!(git(&["checkout", "-q", "HEAD~1"]).ok());
        assert!(git(&["checkout", "-q", "-"]).ok());
        assert!(snap.changed(&dir).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_folder_to_upload_is_compared_with_gits_spelling() {
        let dir = std::env::temp_dir().join(format!("yagui-ftp-gitcase-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Build")).unwrap();
        std::fs::write(dir.join("Build").join("app.js"), "a").unwrap();
        let git = |args: &[&str]| assert!(crate::git::run(&dir, args).ok(), "{args:?}");
        for a in [&["init", "-q"][..], &["config", "user.name", "T"], &["config", "user.email", "t@example.invalid"], &["config", "commit.gpgsign", "false"], &["add", "-A"], &["commit", "-q", "-m", "one"]] {
            git(a);
        }
        std::fs::create_dir_all(dir.join("\u{dc}ber")).unwrap();
        std::fs::write(dir.join("\u{dc}ber").join("x.html"), "x").unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "two"]);
        // Build scripts made the folders anew, written "build" and "über" now; Git keeps
        // "Build" and "Über" (Git's own case folding knows only ASCII letters).
        std::fs::rename(dir.join("Build"), dir.join("tmp")).unwrap();
        std::fs::rename(dir.join("tmp"), dir.join("build")).unwrap();
        std::fs::rename(dir.join("\u{dc}ber"), dir.join("tmp")).unwrap();
        std::fs::rename(dir.join("tmp"), dir.join("\u{fc}ber")).unwrap();
        assert_eq!(syncroot_problem(&dir, "Build/"), None);
        assert_eq!(syncroot_problem(&dir, "\u{dc}ber/"), None);
        // (Where the file system tells the case apart, "build" is a folder of its own.)
        if dir.join("Build").is_dir() {
            let p = syncroot_problem(&dir, "build/").unwrap();
            assert!(p.contains("Build/"), "{p}");
            let p = syncroot_problem(&dir, "\u{fc}ber/").unwrap();
            assert!(p.contains("\u{dc}ber/"), "{p}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A file system that tells the letter case apart: "docs" is a folder of its own beside Git's
    /// "Docs" (built files, uploaded through .git-ftp-include).
    #[cfg(target_os = "linux")]
    #[test]
    fn a_folder_of_its_own_in_another_letter_case_is_taken() {
        let dir = std::env::temp_dir().join(format!("yagui-ftp-docs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Docs")).unwrap();
        std::fs::write(dir.join("Docs").join("index.md"), "# sources").unwrap();
        let git = |args: &[&str]| assert!(crate::git::run(&dir, args).ok(), "{args:?}");
        for a in [&["init", "-q"][..], &["config", "user.name", "T"], &["config", "user.email", "t@example.invalid"], &["config", "commit.gpgsign", "false"], &["add", "-A"], &["commit", "-q", "-m", "one"]] {
            git(a);
        }
        std::fs::create_dir_all(dir.join("docs")).unwrap();
        assert_eq!(syncroot_problem(&dir, "docs/"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_old_entry_that_becomes_the_newest_is_no_change() {
        let dir = std::env::temp_dir().join(format!("yagui-ftp-reflog2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        let days_ago = |d: u64| format!("{} +0000", now - d * 86400);
        let git = |args: &[&str], date: Option<String>| {
            let mut c = crate::git::git_command(Some(&dir), &args.iter().map(|s| s.to_string()).collect::<Vec<_>>());
            if let Some(d) = date {
                c.env("GIT_COMMITTER_DATE", &d).env("GIT_AUTHOR_DATE", &d);
            }
            assert!(c.output().unwrap().status.success(), "{args:?}");
        };
        for a in [&["init", "-q"][..], &["config", "user.name", "T"], &["config", "user.email", "t@example.invalid"], &["config", "commit.gpgsign", "false"]] {
            git(a, None);
        }
        git(&["commit", "-q", "--allow-empty", "-m", "one"], Some(days_ago(70)));
        git(&["commit", "-q", "--allow-empty", "-m", "two"], Some(days_ago(60)));
        git(&["commit", "-q", "--allow-empty", "-m", "three"], Some(days_ago(45)));
        // Five weeks ago "three" was dropped again; its entries expire after 30 days, "two" stays.
        git(&["reset", "-q", "--hard", "HEAD~1"], Some(days_ago(35)));
        let snap = Snapshot::take(&dir, &rev(&dir, "HEAD").unwrap());
        git(&["reflog", "expire", "--all"], None);
        assert_eq!(snap.changed(&dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn names_a_server_could_take_for_another_path_are_not_sent() {
        assert!(bad_name("a\\..\\..\\index.php").is_some());
        assert!(bad_name("a\rDELE b").is_some());
        assert!(bad_name("dir/Über uns.html").is_none());
    }

    #[test]
    fn what_is_uploaded_is_not_also_deleted() {
        let mut del = vec!["app.js".to_string(), "Logo.PNG".to_string(), "old.txt".to_string()];
        drop_uploaded(&mut del, &["app.js".into(), "logo.png".into()]);
        assert_eq!(del, vec!["old.txt"]);
    }
}
