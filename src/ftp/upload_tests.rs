//! Uploads with the real curl and git against the small FTP server in `fake.rs`.

use super::fake::FakeFtp;
use super::*;

fn git(dir: &Path, args: &[&str]) -> String {
    let o = crate::git::run(dir, args);
    assert!(o.ok(), "git {args:?}: {}", o.stderr);
    o.stdout
}

/// A fresh repository in the temp folder, independent of the user's git settings.
fn repo(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("yagui-ftp-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for args in [&["init", "-q"][..], &["config", "user.name", "Test"], &["config", "user.email", "test@example.invalid"], &["config", "core.autocrlf", "false"], &["config", "commit.gpgsign", "false"]] {
        git(&dir, args);
    }
    dir
}

fn write(dir: &Path, rel: &str, text: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn commit(dir: &Path, msg: &str) -> String {
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", msg]);
    git(dir, &["rev-parse", "HEAD"]).trim().to_string()
}

fn target(s: &FakeFtp, path: &str) -> Target {
    Target { url: s.url(path), user: "deploy".into(), password: "s3cret".into(), log_file: LOG_FILE.into(), ..Default::default() }
}

fn go(dir: &Path, t: &Target, action: Action, o: &RunOpts) -> (Result<String, String>, String) {
    let out = std::sync::Mutex::new(String::new());
    let r = run(dir, t, "", action, o, &|s| {
        let mut o = out.lock().unwrap();
        o.push_str(s);
        o.push('\n');
    }, &AtomicBool::new(false));
    let log = out.into_inner().unwrap();
    assert!(!log.contains("s3cret"), "the password shows in the log:\n{log}");
    (r, log)
}

fn ok(dir: &Path, t: &Target, action: Action) -> String {
    let (r, log) = go(dir, t, action, &RunOpts::default());
    assert!(r.is_ok(), "{r:?}\n{log}");
    log
}

/// Sets a hook of the repository (runnable, as Git wants it).
fn hook(dir: &Path, name: &str, text: &str) {
    let f = dir.join(".git/hooks").join(name);
    std::fs::write(&f, text).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

/// A submodule of `dir` at `path`, made from a new repository with these files.
fn submodule(dir: &Path, path: &str, name: &str, files: &[(&str, &str)]) -> PathBuf {
    let lib = repo(name);
    for (f, text) in files {
        write(&lib, f, text);
    }
    commit(&lib, "lib");
    let url = lib.to_string_lossy().replace('\\', "/");
    git(dir, &["-c", "protocol.file.allow=always", "submodule", "add", "-q", &url, path]);
    let sub = dir.join(path);
    for args in [&["config", "user.name", "Test"][..], &["config", "user.email", "test@example.invalid"], &["config", "commit.gpgsign", "false"], &["config", "core.autocrlf", "false"]] {
        git(&sub, args);
    }
    sub
}

fn stors(s: &FakeFtp) -> Vec<String> {
    s.commands().into_iter().filter(|c| c.starts_with("STOR ")).collect()
}

fn deles(s: &FakeFtp) -> Vec<String> {
    s.commands().into_iter().filter(|c| c.starts_with("DELE ")).collect()
}

#[test]
fn a_first_upload_sends_every_file_and_notes_the_commit() {
    let s = FakeFtp::start("deploy", "s3cret");
    let dir = repo("init");
    write(&dir, "index.html", "<h1>Hi</h1>");
    write(&dir, "css/site.css", "body{}");
    write(&dir, "Über uns.html", "ü");
    write(&dir, "a#b c%.txt", "odd");
    write(&dir, "-", "a file called minus");
    write(&dir, "notes.md", "not for the server");
    write(&dir, ".git-ftp-ignore", "*.md\n.git-ftp-ignore\n");
    let head = commit(&dir, "first");
    let t = target(&s, "site");
    ok(&dir, &t, Action::Init);
    assert_eq!(s.text("/site/index.html").as_deref(), Some("<h1>Hi</h1>"));
    assert_eq!(s.text("/site/css/site.css").as_deref(), Some("body{}"));
    assert_eq!(s.text("/site/Über uns.html").as_deref(), Some("ü"));
    assert_eq!(s.text("/site/a#b c%.txt").as_deref(), Some("odd"));
    // Not read from standard input, where curl's settings are.
    assert_eq!(s.text("/site/-").as_deref(), Some("a file called minus"));
    assert_eq!(s.text("/site/.git-ftp.log"), Some(format!("{head}\n")));
    assert_eq!(s.file("/site/notes.md"), None);
    assert_eq!(s.file("/site/.git-ftp-ignore"), None);
    // A second first upload is refused: the server has a commit already.
    let (r, _) = go(&dir, &t, Action::Init, &RunOpts::default());
    assert!(r.unwrap_err().contains(&head[..7]));
}

#[test]
fn an_upload_sends_what_changed_and_deletes_what_was_removed() {
    let s = FakeFtp::start("deploy", "s3cret");
    let dir = repo("push");
    write(&dir, "a.txt", "1");
    write(&dir, "old/b.txt", "b");
    write(&dir, "keep.txt", "k");
    commit(&dir, "one");
    let t = target(&s, "www/site");
    ok(&dir, &t, Action::Init);
    // Someone changed a file on the server that the next upload doesn't touch.
    s.put("/www/site/keep.txt", b"server");
    write(&dir, "a.txt", "2");
    std::fs::remove_file(dir.join("old/b.txt")).unwrap();
    write(&dir, "new dir/c.txt", "c");
    let head = commit(&dir, "two");
    s.forget_commands();
    let log = ok(&dir, &t, Action::Push);
    assert_eq!(s.text("/www/site/a.txt").as_deref(), Some("2"));
    assert_eq!(s.file("/www/site/old/b.txt"), None);
    assert_eq!(s.text("/www/site/new dir/c.txt").as_deref(), Some("c"));
    assert_eq!(s.text("/www/site/keep.txt").as_deref(), Some("server"));
    assert_eq!(s.text("/www/site/.git-ftp.log"), Some(format!("{head}\n")));
    assert_eq!(deles(&s), vec!["DELE www/site/old/b.txt"]);
    // Deleting needs no listing.
    let cmds = s.commands();
    assert!(!cmds.iter().any(|c| c == "LIST" || c == "NLST"), "{cmds:?}");
    assert_eq!(stors(&s), vec!["STOR a.txt", "STOR c.txt", "STOR .git-ftp.log"]);
    assert!(log.contains("a.txt") && log.contains("old/b.txt"), "{log}");
    // Up to date now: nothing is sent.
    s.forget_commands();
    ok(&dir, &t, Action::Push);
    assert!(stors(&s).is_empty());
}

#[test]
fn a_folder_of_the_repository_and_built_files() {
    let s = FakeFtp::start("deploy", "s3cret");
    let dir = repo("syncroot");
    write(&dir, "src/app.ts", "let a = 1");
    write(&dir, "dist/index.html", "i");
    write(&dir, "README.md", "r");
    write(&dir, "composer.lock", "{}");
    write(&dir, ".gitignore", "dist/app.js\ndist/VERSION\ndist/vendor/\n");
    write(&dir, ".git-ftp-include", "dist/app.js:/src/app.ts\n!dist/VERSION\ndist/vendor/:/composer.lock\ndist/gone.css:/src/app.ts\n");
    commit(&dir, "one");
    // Built files, not tracked by Git.
    write(&dir, "dist/app.js", "var a = 1");
    write(&dir, "dist/VERSION", "1.0");
    write(&dir, "dist/vendor/lib/x.js", "x");
    let mut t = target(&s, "");
    t.syncroot = "dist".into();
    ok(&dir, &t, Action::Init);
    assert_eq!(s.files(), vec!["/.git-ftp.log", "/VERSION", "/app.js", "/index.html", "/vendor/lib/x.js"]);
    // A first upload deletes nothing, also not the built file that isn't there.
    assert!(deles(&s).is_empty());
    // Only a change of its source brings a built file again; a "!" file always goes.
    write(&dir, "dist/index.html", "i2");
    write(&dir, "dist/app.js", "var a = 2");
    commit(&dir, "html only");
    s.forget_commands();
    ok(&dir, &t, Action::Push);
    assert_eq!(stors(&s), vec!["STOR VERSION", "STOR index.html", "STOR .git-ftp.log"]);
    // A built file that is gone locally is deleted on the server when its source changes.
    s.put("/gone.css", b"old");
    write(&dir, "src/app.ts", "let a = 2");
    commit(&dir, "source");
    ok(&dir, &t, Action::Push);
    assert_eq!(s.file("/gone.css"), None);
    assert_eq!(s.text("/app.js").as_deref(), Some("var a = 2"));
    // Uploading all files again deletes nothing.
    s.put("/gone.css", b"again");
    s.forget_commands();
    ok(&dir, &t, Action::All);
    assert_eq!(s.text("/gone.css").as_deref(), Some("again"));
    assert!(deles(&s).is_empty(), "{:?}", deles(&s));
}

#[test]
fn a_file_that_is_built_now_is_uploaded_not_deleted() {
    let s = FakeFtp::start("deploy", "s3cret");
    let dir = repo("built");
    write(&dir, "app.js", "tracked");
    commit(&dir, "one");
    let t = target(&s, "site");
    ok(&dir, &t, Action::Init);
    // app.js is built from now on: no longer tracked, always uploaded.
    git(&dir, &["rm", "-q", "--cached", "app.js"]);
    write(&dir, ".gitignore", "app.js\n");
    write(&dir, ".git-ftp-include", "!app.js\n");
    write(&dir, "app.js", "built");
    commit(&dir, "built now");
    s.forget_commands();
    ok(&dir, &t, Action::Push);
    assert_eq!(s.text("/site/app.js").as_deref(), Some("built"));
    assert!(deles(&s).is_empty(), "{:?}", deles(&s));
}

#[test]
fn what_cant_be_sent_stops_the_upload() {
    let s = FakeFtp::start("deploy", "s3cret");
    let dir = repo("blocked");
    write(&dir, "a.txt", "1");
    write(&dir, ".git-ftp-include", "!../outside.txt\n!.git/config\n");
    commit(&dir, "one");
    let t = target(&s, "site");
    let (r, log) = go(&dir, &t, Action::Init, &RunOpts::default());
    let e = r.unwrap_err();
    assert!(e.contains("../outside.txt") && e.contains(".git/config"), "{e}\n{log}");
    assert!(s.files().is_empty(), "{:?}", s.files());
    // The check shows them before anything is tried.
    let c = check(&dir, &t, "", &AtomicBool::new(false));
    assert_eq!(c.plan.unwrap().unwrap().blocked.len(), 2);
    // Without those lines it goes through.
    write(&dir, ".git-ftp-include", "");
    commit(&dir, "two");
    ok(&dir, &t, Action::Init);
    assert!(s.text("/site/a.txt").is_some());
}

#[cfg(unix)]
#[test]
fn a_link_out_of_the_repository_is_not_followed() {
    let s = FakeFtp::start("deploy", "s3cret");
    let dir = repo("link");
    let outside = dir.with_extension("secret");
    std::fs::write(&outside, "private").unwrap();
    std::os::unix::fs::symlink(&outside, dir.join("innocent.txt")).unwrap();
    std::os::unix::fs::symlink(".git/config", dir.join("robots.txt")).unwrap();
    write(&dir, "a.txt", "1");
    commit(&dir, "one");
    let (r, _) = go(&dir, &target(&s, "site"), Action::Init, &RunOpts::default());
    let e = r.unwrap_err();
    assert!(e.contains("innocent.txt") && e.contains("robots.txt"), "{e}");
    assert!(s.files().is_empty());
    let _ = std::fs::remove_file(outside);
}

#[test]
fn catchup_only_notes_the_commit_and_a_dry_run_changes_nothing() {
    let s = FakeFtp::start("deploy", "s3cret");
    let dir = repo("catchup");
    write(&dir, "a.txt", "1");
    let head = commit(&dir, "one");
    let t = target(&s, "site");
    // Nothing uploaded yet: an upload of the changes says to start with the first upload.
    let (r, _) = go(&dir, &t, Action::Push, &RunOpts::default());
    assert!(r.is_err());
    let (r, log) = go(&dir, &t, Action::Init, &RunOpts { dry_run: true, ..Default::default() });
    assert!(r.is_ok(), "{log}");
    assert!(s.files().is_empty());
    assert!(log.contains("a.txt"), "{log}");
    ok(&dir, &t, Action::Catchup);
    assert_eq!(s.files(), vec!["/site/.git-ftp.log"]);
    assert_eq!(s.text("/site/.git-ftp.log"), Some(format!("{head}\n")));
}

#[test]
fn nothing_is_uploaded_when_something_changed_meanwhile() {
    let s = FakeFtp::start("deploy", "s3cret");
    let dir = repo("refuse");
    write(&dir, "a.txt", "1");
    let one = commit(&dir, "one");
    let t = target(&s, "site");
    ok(&dir, &t, Action::Init);
    write(&dir, "a.txt", "2");
    let (r, _) = go(&dir, &t, Action::Push, &RunOpts::default());
    assert!(r.is_err());
    let two = commit(&dir, "two");
    // The dialog showed another commit to upload than HEAD is now.
    let (r, _) = go(&dir, &t, Action::Push, &RunOpts { local: Some(one.clone()), ..Default::default() });
    assert!(r.is_err());
    // The dialog saw the first commit on the server, but someone uploaded in between.
    s.put("/site/.git-ftp.log", b"0123456789012345678901234567890123456789\n");
    let (r, _) = go(&dir, &t, Action::Push, &RunOpts { expect: Some(Some(one.clone())), local: Some(two.clone()), ..Default::default() });
    assert!(r.is_err());
    assert_eq!(s.text("/site/a.txt").as_deref(), Some("1"));
    // A commit this repository doesn't know: only "upload all" helps.
    let (r, _) = go(&dir, &t, Action::Push, &RunOpts::default());
    assert!(r.unwrap_err().contains("0123456"));
    ok(&dir, &t, Action::All);
    assert_eq!(s.text("/site/a.txt").as_deref(), Some("2"));
}

#[test]
fn the_check_tells_what_an_upload_would_do() {
    let s = FakeFtp::start("deploy", "s3cret");
    let dir = repo("check");
    write(&dir, "a.txt", "1");
    write(&dir, "b.txt", "b");
    let one = commit(&dir, "one");
    let t = target(&s, "site");
    let no = AtomicBool::new(false);
    let c = check(&dir, &t, "", &no);
    assert_eq!(c.server, Ok(None));
    assert!(c.problems.is_empty(), "{:?}", c.problems);
    assert_eq!(c.plan.unwrap().unwrap().upload, vec!["a.txt", "b.txt"]);
    assert!(!c.up_to_date);
    ok(&dir, &t, Action::Init);
    let c = check(&dir, &t, "", &no);
    assert!(c.up_to_date && c.plan.is_none() && c.behind == 0);
    write(&dir, "a.txt", "2");
    std::fs::remove_file(dir.join("b.txt")).unwrap();
    let two = commit(&dir, "two");
    let c = check(&dir, &t, "", &no);
    assert_eq!(c.server, Ok(Some(one.clone())));
    assert_eq!((c.local.as_str(), c.subject.as_str(), c.behind, c.ahead, c.unknown), (two.as_str(), "two", 1, 0, false));
    assert_eq!(c.server_subject, "one");
    let p = c.plan.unwrap().unwrap();
    assert_eq!((p.upload, p.delete), (vec!["a.txt".to_string()], vec!["b.txt".to_string()]));
    // A wrong password is a login error; a typed password goes before the stored one.
    let mut wrong = t.clone();
    wrong.password = "nope".into();
    assert!(matches!(check(&dir, &wrong, "", &no).server, Err(ConnErr::Login(_))));
    assert_eq!(check(&dir, &wrong, "s3cret", &no).server, Ok(Some(one.clone())));
    // The server further than here: uploading would go back.
    ok(&dir, &t, Action::Push);
    git(&dir, &["reset", "-q", "--hard", &one]);
    let c = check(&dir, &t, "", &no);
    assert_eq!((c.behind, c.ahead), (0, 1));
    // Uncommitted changes, the wrong branch and a log file outside the folder are problems.
    write(&dir, "a.txt", "3");
    let mut other = t.clone();
    other.branch = "production".into();
    other.log_file = "../index.php".into();
    assert_eq!(check(&dir, &other, "", &no).problems.len(), 3);
}

#[test]
fn ftpes_never_sends_the_login_without_tls() {
    // The test server has no TLS: an ftpes:// address must stop before the user name.
    let s = FakeFtp::start("deploy", "s3cret");
    let dir = repo("ftpes");
    write(&dir, "a.txt", "1");
    commit(&dir, "one");
    let mut t = target(&s, "site");
    t.url = t.url.replace("ftp://", "ftpes://");
    let c = check(&dir, &t, "", &AtomicBool::new(false));
    match c.server {
        Err(ConnErr::Other(m)) => assert!(m.contains("TLS"), "{m}"),
        other => panic!("{other:?}"),
    }
    let cmds = s.commands();
    assert!(cmds.iter().any(|c| c.starts_with("AUTH")), "{cmds:?}");
    assert!(!cmds.iter().any(|c| c.starts_with("USER") || c.starts_with("PASS")), "{cmds:?}");
}

#[test]
fn the_pre_upload_hook_sees_the_files_and_can_stop_the_upload() {
    let s = FakeFtp::start("deploy", "s3cret");
    let dir = repo("hook");
    write(&dir, "a.txt", "TODO");
    commit(&dir, "one");
    let set_hook = |text: &str| hook(&dir, "pre-ftp-push", text);
    set_hook("#!/bin/sh\necho \"args: $1 $2 $3 $4.\"\ncat > .git/hook-stdin\nexit 1\n");
    let t = target(&s, "site");
    let (r, log) = go(&dir, &t, Action::Init, &RunOpts::default());
    assert!(r.is_err(), "{log}");
    assert!(s.files().is_empty());
    let head = git(&dir, &["rev-parse", "HEAD"]).trim().to_string();
    let host = format!("127.0.0.1:{}", s.port);
    assert!(log.contains(&format!("args: {host} ftp://deploy:***@{host}/site/ {head} .")), "{log}");
    assert_eq!(std::fs::read(dir.join(".git/hook-stdin")).unwrap(), b"A a.txt\0");
    // A hook without a "#!" line runs too (with the shell, as git-ftp runs hooks).
    set_hook("echo plain hook\nexit 3\n");
    let (r, log) = go(&dir, &t, Action::Init, &RunOpts::default());
    assert!(r.is_err() && log.contains("plain hook"), "{log}");
    // Without the hook it goes through.
    let (r, log) = go(&dir, &t, Action::Init, &RunOpts { no_verify: true, ..Default::default() });
    assert!(r.is_ok(), "{log}");
}

#[test]
fn a_submodule_goes_into_its_own_folder() {
    let s = FakeFtp::start("deploy", "s3cret");
    let lib = repo("sublib");
    write(&lib, "lib.js", "v1");
    commit(&lib, "lib one");
    let dir = repo("subparent");
    write(&dir, "index.html", "i");
    let url = lib.to_string_lossy().replace('\\', "/");
    git(&dir, &["-c", "protocol.file.allow=always", "submodule", "add", "-q", &url, "vendor/lib"]);
    commit(&dir, "with lib");
    let t = target(&s, "site");
    ok(&dir, &t, Action::Init);
    let sub_head = git(&dir.join("vendor/lib"), &["rev-parse", "HEAD"]).trim().to_string();
    assert_eq!(s.text("/site/vendor/lib/lib.js").as_deref(), Some("v1"));
    assert_eq!(s.text("/site/vendor/lib/.git-ftp.log"), Some(format!("{sub_head}\n")));
    assert!(s.text("/site/.gitmodules").is_some());
    // A new commit in the submodule: only its change goes up.
    let sub = dir.join("vendor/lib");
    git(&sub, &["config", "user.name", "Test"]);
    git(&sub, &["config", "user.email", "test@example.invalid"]);
    git(&sub, &["config", "commit.gpgsign", "false"]);
    write(&sub, "lib.js", "v2");
    commit(&sub, "lib two");
    commit(&dir, "newer lib");
    s.forget_commands();
    ok(&dir, &t, Action::Push);
    assert_eq!(s.text("/site/vendor/lib/lib.js").as_deref(), Some("v2"));
    assert_eq!(stors(&s), vec!["STOR lib.js", "STOR .git-ftp.log", "STOR .git-ftp.log"]);
    // All files again: the submodule's too.
    s.forget_commands();
    ok(&dir, &t, Action::All);
    assert!(stors(&s).contains(&"STOR lib.js".to_string()), "{:?}", stors(&s));
    // A submodule that isn't checked out stops the upload (its files would be missing).
    git(&dir, &["submodule", "deinit", "-q", "-f", "vendor/lib"]);
    let (r, _) = go(&dir, &t, Action::All, &RunOpts::default());
    assert!(r.unwrap_err().contains("vendor/lib"));
}

#[test]
fn a_folder_that_becomes_a_submodule_keeps_the_submodules_files() {
    let s = FakeFtp::start("deploy", "s3cret");
    let dir = repo("tosub");
    write(&dir, "index.html", "i");
    write(&dir, "vendor/lib/lib.js", "tracked here");
    write(&dir, "vendor/lib/old.js", "only here");
    let one = commit(&dir, "lib in the repository");
    let t = target(&s, "site");
    ok(&dir, &t, Action::Init);
    // The folder becomes a submodule, which has a file of the same name.
    git(&dir, &["rm", "-r", "-q", "vendor/lib"]);
    let sub = submodule(&dir, "vendor/lib", "tosublib", &[("lib.js", "from the submodule")]);
    commit(&dir, "lib as a submodule");
    ok(&dir, &t, Action::Push);
    assert_eq!(s.text("/site/vendor/lib/lib.js").as_deref(), Some("from the submodule"));
    assert_eq!(s.file("/site/vendor/lib/old.js"), None);
    let sub_head = git(&sub, &["rev-parse", "HEAD"]).trim().to_string();
    assert_eq!(s.text("/site/vendor/lib/.git-ftp.log"), Some(format!("{sub_head}\n")));
    // Had the upload stopped before the parent's log (the submodule's was written), the next one
    // deletes the folder's old files again: the submodule then goes up whole, not "up to date".
    s.put("/site/.git-ftp.log", format!("{one}\n").as_bytes());
    ok(&dir, &t, Action::Push);
    assert_eq!(s.text("/site/vendor/lib/lib.js").as_deref(), Some("from the submodule"));
}

#[test]
fn the_server_keeps_its_commit_when_the_repository_changes_during_the_upload() {
    let s = FakeFtp::start("deploy", "s3cret");
    let dir = repo("during");
    write(&dir, "a.txt", "1");
    let one = commit(&dir, "one");
    let t = target(&s, "site");
    ok(&dir, &t, Action::Init);
    write(&dir, "a.txt", "2");
    commit(&dir, "two");
    git(&dir, &["branch", "-q", "other", &one]);
    // Meanwhile another branch is checked out, and this one again: HEAD is where it was.
    hook(&dir, "pre-ftp-push", "#!/bin/sh\ngit checkout -q other && git checkout -q -\n");
    let (r, log) = go(&dir, &t, Action::Push, &RunOpts::default());
    assert!(r.as_ref().is_err_and(|e| e.contains(&one[..7])), "{r:?}\n{log}");
    assert_eq!(s.text("/site/a.txt").as_deref(), Some("1"));
    assert_eq!(s.text("/site/.git-ftp.log"), Some(format!("{one}\n")));
    // A file changed meanwhile.
    hook(&dir, "pre-ftp-push", "#!/bin/sh\necho edited > a.txt\n");
    let (r, log) = go(&dir, &t, Action::Push, &RunOpts::default());
    assert!(r.is_err(), "{log}");
    assert_eq!(s.text("/site/a.txt").as_deref(), Some("1"));
    // As it should be, it goes through.
    git(&dir, &["checkout", "-q", "--", "a.txt"]);
    std::fs::remove_file(dir.join(".git/hooks/pre-ftp-push")).unwrap();
    ok(&dir, &t, Action::Push);
    assert_eq!(s.text("/site/a.txt").as_deref(), Some("2"));
}

#[test]
fn files_git_is_told_to_overlook_are_compared_before_they_go() {
    let s = FakeFtp::start("deploy", "s3cret");
    let dir = repo("overlook");
    write(&dir, "config.php", "production");
    write(&dir, "index.php", "v1");
    write(&dir, "same.php", "same");
    // (Committed with Windows line ends; checked out as they are, though Git now converts.)
    write(&dir, "crlf.php", "a\r\nb\r\n");
    commit(&dir, "one");
    git(&dir, &["config", "core.autocrlf", "true"]);
    git(&dir, &["update-index", "--skip-worktree", "config.php", "same.php", "crlf.php"]);
    git(&dir, &["update-index", "--assume-unchanged", "index.php"]);
    write(&dir, "config.php", "the local password");
    write(&dir, "index.php", "v1 with a local change");
    let t = target(&s, "site");
    let c = check(&dir, &t, "", &AtomicBool::new(false));
    // Git's status doesn't show them; the upload would send them as they are now.
    assert!(c.problems.is_empty(), "{:?}", c.problems);
    let blocked: Vec<String> = c.plan.unwrap().unwrap().blocked.into_iter().map(|(f, _)| f).collect();
    assert_eq!(blocked, vec!["config.php", "index.php"]);
    let (r, _) = go(&dir, &t, Action::Init, &RunOpts::default());
    assert!(r.is_err());
    assert!(s.files().is_empty(), "{:?}", s.files());
}

#[test]
fn a_file_git_is_told_to_overlook_that_changes_during_the_upload_stops_it() {
    let s = FakeFtp::start("deploy", "s3cret");
    let dir = repo("overlookrun");
    write(&dir, "config.php", "production");
    write(&dir, "index.php", "i");
    commit(&dir, "one");
    git(&dir, &["update-index", "--skip-worktree", "config.php"]);
    // As it is in the commit when the upload is planned; the local password goes in meanwhile.
    hook(&dir, "pre-ftp-push", "#!/bin/sh\necho 'the local password' > config.php\n");
    let (r, log) = go(&dir, &target(&s, "site"), Action::Init, &RunOpts::default());
    assert!(r.as_ref().is_err_and(|e| e.contains("config.php")), "{r:?}\n{log}");
    assert_eq!(s.file("/site/config.php"), None);
}

#[test]
fn a_file_git_is_told_to_overlook_that_changes_while_its_part_goes_up_stops_it() {
    let s = FakeFtp::start("deploy", "s3cret");
    let dir = repo("overlookpart");
    write(&dir, "a.txt", "first in the part");
    write(&dir, "config.php", "production");
    commit(&dir, "one");
    git(&dir, &["update-index", "--skip-worktree", "config.php"]);
    // The local password goes in while the part's first file is on its way.
    let cfg = dir.join("config.php");
    s.on_stor("a.txt", move || std::fs::write(&cfg, "the local password").unwrap());
    let (r, log) = go(&dir, &target(&s, "site"), Action::Init, &RunOpts::default());
    assert!(r.as_ref().is_err_and(|e| e.contains("config.php")), "{r:?}\n{log}");
    // The server's log names no commit whose files it doesn't have.
    assert_eq!(s.file("/site/.git-ftp.log"), None);
}

#[test]
fn marking_as_uploaded_checks_every_submodule_first() {
    let s = FakeFtp::start("deploy", "s3cret");
    let dir = repo("catchsub");
    write(&dir, "index.html", "i");
    let sub = submodule(&dir, "vendor/lib", "catchsublib", &[("lib.js", "v1")]);
    let head = commit(&dir, "with lib");
    let sub_head = git(&sub, &["rev-parse", "HEAD"]).trim().to_string();
    // The submodule uploads only its build folder, which isn't built here: marking sends no files.
    git(&sub, &["config", "git-ftp.syncroot", "build"]);
    ok(&dir, &target(&s, "site"), Action::Catchup);
    assert_eq!(s.text("/site/.git-ftp.log"), Some(format!("{head}\n")));
    assert_eq!(s.text("/site/vendor/lib/.git-ftp.log"), Some(format!("{sub_head}\n")));
    // A submodule whose log file would land outside its folder stops it before anything is noted.
    let s2 = FakeFtp::start("deploy", "s3cret");
    git(&sub, &["config", "git-ftp.deployedsha1file", "../escape.log"]);
    let (r, log) = go(&dir, &target(&s2, "site"), Action::Catchup, &RunOpts::default());
    assert!(r.is_err(), "{log}");
    assert!(s2.files().is_empty(), "{:?}", s2.files());
}

#[test]
fn a_submodule_counts_whatever_git_is_told_to_ignore() {
    let s = FakeFtp::start("deploy", "s3cret");
    let dir = repo("subignore");
    write(&dir, "index.html", "i");
    let sub = submodule(&dir, "vendor/lib", "subignorelib", &[("lib.js", "v1")]);
    git(&dir, &["config", "-f", ".gitmodules", "submodule.vendor/lib.ignore", "all"]);
    commit(&dir, "with lib, ignored");
    let t = target(&s, "site");
    ok(&dir, &t, Action::Init);
    let no = AtomicBool::new(false);
    // Files Git doesn't track never go up, in a submodule neither: they stop nothing.
    write(&sub, "lib.js.orig", "left over from a merge");
    assert!(check(&dir, &t, "", &no).problems.is_empty());
    std::fs::remove_file(sub.join("lib.js.orig")).unwrap();
    // An uncommitted change in the submodule would go up as it is.
    write(&sub, "lib.js", "a local change");
    assert!(!check(&dir, &t, "", &no).problems.is_empty());
    git(&sub, &["checkout", "-q", "--", "lib.js"]);
    // A newer submodule commit goes up, though Git's diff is told to ignore the submodule.
    write(&sub, "lib.js", "v2");
    let v2 = commit(&sub, "lib two");
    git(&dir, &["update-index", "--cacheinfo", &format!("160000,{v2},vendor/lib")]);
    git(&dir, &["commit", "-q", "-m", "newer lib"]);
    assert!(check(&dir, &t, "", &no).problems.is_empty());
    ok(&dir, &t, Action::Push);
    assert_eq!(s.text("/site/vendor/lib/lib.js").as_deref(), Some("v2"));
    assert_eq!(s.text("/site/vendor/lib/.git-ftp.log"), Some(format!("{v2}\n")));
}

/// Git for Windows' curl reads file names in the ANSI code page; names beyond ASCII are
/// copied to a plain name first.
#[cfg(windows)]
#[test]
fn names_beyond_ascii_with_a_curl_that_reads_ansi_names() {
    let Some(gitcurl) = remote::git_curl() else { return };
    let s = FakeFtp::start("deploy", "s3cret");
    let dir = repo("ansi");
    write(&dir, "Größe ä.txt", "ü");
    write(&dir, "plain.txt", "p");
    commit(&dir, "one");
    remote::force_curl(Some(gitcurl));
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| ok(&dir, &target(&s, "site"), Action::Init)));
    remote::force_curl(None);
    r.unwrap();
    assert_eq!(s.text("/site/Größe ä.txt").as_deref(), Some("ü"));
    assert_eq!(s.text("/site/plain.txt").as_deref(), Some("p"));
}
