//! The server side: the address of the remote folder, and curl, which carries the files.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Scheme {
    /// Plain FTP: the password and the files travel unencrypted.
    Ftp,
    /// FTP over TLS from the first byte (implicit, usually port 990).
    Ftps,
    /// FTP that switches to TLS right after connecting (explicit, AUTH TLS).
    Ftpes,
    /// SSH file transfer.
    Sftp,
}

impl Scheme {
    pub fn name(self) -> &'static str {
        match self {
            Scheme::Ftp => "ftp",
            Scheme::Ftps => "ftps",
            Scheme::Ftpes => "ftpes",
            Scheme::Sftp => "sftp",
        }
    }
}

/// A folder on a server: where the files go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Remote {
    pub scheme: Scheme,
    /// Host name, with `:port` if one is given.
    pub host: String,
    /// The folder, as the server sees it: empty or ending in `/`. On FTP relative to the folder
    /// you land in after logging in (empty: that folder), or absolute if it starts with `/`. On
    /// SFTP always from the root (empty: the root), except a folder starting with `~/`, which is
    /// in the home folder.
    pub path: String,
}

/// A user name and password written into the address (`ftp://user:password@host/...`).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Login {
    pub user: Option<String>,
    pub password: Option<String>,
}

/// Reads an address the way git-ftp does: `ftp://`, `ftps://`, `ftpes://`, `sftp://` or no
/// scheme (FTP), then the host, then the folder. A remote root goes in front of the folder.
pub fn parse_url(url: &str, remote_root: &str) -> Result<(Remote, Login), String> {
    let url = url.trim();
    let (scheme, rest) = match url.split_once("://") {
        Some((s, rest)) => {
            let scheme = match s.to_ascii_lowercase().as_str() {
                "ftp" => Scheme::Ftp,
                "ftps" => Scheme::Ftps,
                "ftpes" => Scheme::Ftpes,
                "sftp" => Scheme::Sftp,
                _ => return Err(trs(format!("Unknown protocol \"{s}://\": use ftp://, ftps://, ftpes:// or sftp://"), format!("Unbekanntes Protokoll „{s}://“: möglich sind ftp://, ftps://, ftpes:// und sftp://"))),
            };
            (scheme, rest)
        }
        None => (Scheme::Ftp, url),
    };
    let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
    let (login, host) = match authority.rsplit_once('@') {
        Some((l, h)) => (Some(l), h),
        None => (None, authority),
    };
    if host.is_empty() || host.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(tr("The address has no server name.", "In der Adresse fehlt der Servername.").into());
    }
    let login = match login {
        Some(l) => {
            let (u, p) = match l.split_once(':') {
                Some((u, p)) => (u, Some(percent_decode(p))),
                None => (l, None),
            };
            Login { user: Some(percent_decode(u)).filter(|u| !u.is_empty()), password: p }
        }
        None => Login::default(),
    };
    let mut path = percent_decode(path);
    let root = remote_root.trim();
    if !root.is_empty() {
        path = format!("{}/{}", root.trim_end_matches('/'), path);
    }
    if !path.is_empty() && !path.ends_with('/') {
        path.push('/');
    }
    if path.chars().any(char::is_control) {
        return Err(tr("The folder in the address has a control character.", "Der Ordner in der Adresse enthält ein Steuerzeichen.").into());
    }
    Ok((Remote { scheme, host: host.to_string(), path }, login))
}

/// `%XX` to the byte it stands for; text that would not be UTF-8 afterwards stays as it is.
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_else(|_| s.to_string())
}

/// An address as it may be shown: a password in it becomes dots.
pub fn mask_url(url: &str) -> String {
    let (prefix, rest) = match url.split_once("://") {
        Some((s, r)) => (format!("{s}://"), r),
        None => (String::new(), url),
    };
    let (authority, path) = rest.find('/').map(|i| rest.split_at(i)).unwrap_or((rest, ""));
    match authority.rsplit_once('@').and_then(|(login, host)| login.split_once(':').map(|(user, _)| (user, host))) {
        Some((user, host)) => format!("{prefix}{user}:••••@{host}{path}"),
        None => url.to_string(),
    }
}

impl Remote {
    fn base(&self) -> String {
        let scheme = if self.scheme == Scheme::Ftpes { "ftp" } else { self.scheme.name() };
        format!("{scheme}://{}/", self.host)
    }

    /// The URL curl uses for a file in the folder.
    pub fn file_url(&self, rel: &str) -> String {
        format!("{}{}", self.base(), encode_path(&format!("{}{}", self.path, rel)))
    }

    /// The folder you land in after logging in; commands such as deleting are sent from there.
    pub fn login_url(&self) -> String {
        self.base()
    }

    /// The address as shown to people and passed to hooks (never with a password).
    pub fn display(&self, user: &str) -> String {
        let at = if user.is_empty() { String::new() } else { format!("{user}@") };
        format!("{}://{at}{}/{}", self.scheme.name(), self.host, self.path)
    }

    /// The command that deletes a file of the folder; a failure (the file is gone already)
    /// does not stop the others.
    pub fn delete_command(&self, rel: &str) -> String {
        let full = format!("{}{}", self.path, rel);
        match self.scheme {
            // SFTP: curl reads `/~/` as the home folder only in a path without quotes, so a path
            // in the home folder goes relative (the server starts there); others from the root.
            Scheme::Sftp => {
                let p = match full.strip_prefix("~/") {
                    Some(rel) => rel.to_string(),
                    None => format!("/{}", full.trim_start_matches('/')),
                };
                format!("*rm {}", sftp_quote(&p))
            }
            _ => format!("*DELE {full}"),
        }
    }

    /// The same server, a folder further down (where a submodule goes).
    pub fn sub(&self, rel: &str) -> Remote {
        let mut path = format!("{}{}", self.path, rel.trim_end_matches('/'));
        path.push('/');
        Remote { scheme: self.scheme, host: self.host.clone(), path }
    }
}

/// A path for curl's SFTP commands: in double quotes, `\` and `"` escaped (the only escapes it
/// knows).
fn sftp_quote(p: &str) -> String {
    format!("\"{}\"", p.replace('\\', "\\\\").replace('"', "\\\""))
}

// ---------------------------------------------------------------------------------------------
// curl

use crate::i18n::{tr, trs};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// A curl program and what it can do (`curl -V`).
#[derive(Clone, Debug)]
pub struct Curl {
    pub path: PathBuf,
    /// The first line of `curl -V`: curl's version, then libcurl's and its libraries'.
    about: String,
    protocols: Vec<String>,
    features: Vec<String>,
}

/// A curl as `curl -V` describes it.
fn from_version_text(path: &Path, text: &str) -> Curl {
    let list = |label: &str| -> Vec<String> { text.lines().find_map(|l| l.strip_prefix(label)).map(|l| l.split_whitespace().map(String::from).collect()).unwrap_or_default() };
    Curl { path: path.to_path_buf(), about: text.lines().next().unwrap_or_default().to_string(), protocols: list("Protocols:").into_iter().map(|p| p.to_ascii_lowercase()).collect(), features: list("Features:") }
}

impl Curl {
    /// curl's version (major, minor) when it does TLS through Windows' Schannel.
    pub fn schannel(&self) -> Option<(u32, u32)> {
        // ("(Schannel)" in parentheses: built in, but another library is used.)
        let mut words = self.about.split_whitespace();
        let version = words.nth(1)?;
        if !words.any(|w| w == "Schannel") {
            return None;
        }
        let mut n = version.split('.').map(|x| x.parse::<u32>().ok());
        Some((n.next()??, n.next()??))
    }

    pub fn can(&self, s: Scheme) -> bool {
        let has = |p: &str| self.protocols.iter().any(|x| x == p);
        match s {
            Scheme::Ftp => has("ftp"),
            Scheme::Ftps => has("ftps"),
            Scheme::Ftpes => has("ftp") && (has("ftps") || self.features.iter().any(|f| f == "SSL")),
            Scheme::Sftp => has("sftp"),
        }
    }

    /// Reads file names as UTF-8. On Windows only a curl built for it ("Unicode") does; others
    /// read them in the ANSI code page.
    pub fn unicode_names(&self) -> bool {
        !cfg!(windows) || self.features.iter().any(|f| f == "Unicode")
    }
}

fn probe(path: &Path) -> Option<Curl> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<PathBuf, Option<Curl>>>> = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(c) = cache.lock().unwrap().get(path) {
        return c.clone();
    }
    let mut c = crate::git::base_command(&path.to_string_lossy(), None);
    c.arg("-V").stdin(std::process::Stdio::null());
    let found = c.output().ok().filter(|o| o.status.success()).map(|o| from_version_text(path, &String::from_utf8_lossy(&o.stdout)));
    cache.lock().unwrap().insert(path.to_path_buf(), found.clone());
    found
}

/// Git for Windows' folder (…/Git), from `git --exec-path` (…/Git/mingw64/libexec/git-core).
pub fn git_root() -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    let exec = crate::git::run(&std::env::temp_dir(), &["--exec-path"]).stdout.trim().to_string();
    Some(Path::new(&exec).parent()?.parent()?.parent()?.to_path_buf())
}

/// Git for Windows' own curl (it can do SFTP, the one in Windows can't).
pub fn git_curl() -> Option<PathBuf> {
    let root = git_root()?;
    ["mingw64", "clangarm64", "mingw32"].iter().map(|d| root.join(d).join("bin").join("curl.exe")).find(|p| p.is_file())
}

fn candidates() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = vec![];
    if cfg!(windows) {
        // Windows' own curl reads Unicode names; Git's can do SFTP.
        if let Some(root) = std::env::var_os("SystemRoot") {
            v.push(PathBuf::from(root).join("System32").join("curl.exe"));
        }
        v.extend(git_curl());
    }
    if cfg!(target_os = "macos") {
        // The system's first, then curl from Homebrew (kept out of PATH) or MacPorts, which can
        // do SFTP.
        v.extend(["/usr/bin/curl", "/opt/homebrew/opt/curl/bin/curl", "/usr/local/opt/curl/bin/curl", "/opt/local/bin/curl"].map(PathBuf::from));
    }
    v.push(PathBuf::from("curl"));
    v
}

#[cfg(test)]
thread_local! {
    static FORCED: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// Tests: use this curl on this thread.
#[cfg(all(test, windows))]
pub fn force_curl(p: Option<PathBuf>) {
    FORCED.with(|f| *f.borrow_mut() = p);
}

/// The first curl that can talk to this kind of server.
pub fn find_curl(s: Scheme) -> Result<Curl, String> {
    #[cfg(test)]
    if let Some(p) = FORCED.with(|f| f.borrow().clone()) {
        return probe(&p).ok_or_else(|| format!("{} -V failed", p.display()));
    }
    let found: Vec<Curl> = candidates().iter().filter_map(|p| probe(p)).collect();
    if let Some(c) = found.iter().find(|c| c.can(s)) {
        return Ok(c.clone());
    }
    if found.is_empty() {
        return Err(tr("curl is not installed; YAGUI transfers the files with it (Debian/Ubuntu: sudo apt install curl).", "curl ist nicht installiert; YAGUI überträgt die Dateien damit (Debian/Ubuntu: sudo apt install curl).").into());
    }
    Err(match s {
        Scheme::Sftp if cfg!(windows) => tr("No curl on this computer can do SFTP. Git for Windows brings one: install or update Git for Windows.", "Kein curl auf diesem Computer kann SFTP. Git for Windows bringt eines mit: installiere oder aktualisiere Git for Windows.").into(),
        Scheme::Sftp if cfg!(target_os = "macos") => tr("The curl of macOS can't do SFTP. Install curl with Homebrew (brew install curl); YAGUI then uses that one.", "Das curl von macOS kann kein SFTP. Installiere curl mit Homebrew (brew install curl); YAGUI nimmt dann dieses.").into(),
        _ => trs(format!("The installed curl can't do {}.", s.name().to_uppercase()), format!("Das installierte curl kann kein {}.", s.name().to_uppercase())),
    })
}

/// What a program printed and how it ended.
pub struct Proc {
    pub code: i32,
    pub out: Vec<u8>,
    pub err: String,
}

/// Runs a program with `input` on its standard input; every line it prints goes to `on_line`
/// as it comes. `cancel` stops it and everything it started.
pub fn exec(mut cmd: std::process::Command, input: Vec<u8>, cancel: &AtomicBool, mut on_line: impl FnMut(&str)) -> Result<Proc, String> {
    use std::process::Stdio;
    use std::sync::mpsc::RecvTimeoutError;
    use std::time::{Duration, Instant};
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let tree = crate::git::ProcessTree::new(&child);
    // (Not waited for: a program may end without reading all of it.)
    let stdin = child.stdin.take();
    std::thread::spawn(move || {
        if let Some(mut s) = stdin {
            let _ = s.write_all(&input);
        }
    });
    // Both outputs come as (from standard error, bytes).
    let (tx, rx) = std::sync::mpsc::channel::<(bool, Vec<u8>)>();
    let reader = |r: Option<Box<dyn Read + Send>>, err: bool, tx: std::sync::mpsc::Sender<(bool, Vec<u8>)>| {
        std::thread::spawn(move || {
            let mut buf = [0u8; 16384];
            let Some(mut r) = r else { return };
            // Once nobody takes the output any more, something the program left running may
            // still print: that is read and dropped, or it would die of a closed pipe.
            let mut taken = true;
            loop {
                match r.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if taken && tx.send((err, buf[..n].to_vec())).is_err() {
                            taken = false;
                        }
                    }
                }
            }
        })
    };
    reader(child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>), false, tx.clone());
    reader(child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>), true, tx);
    // (Kept up to a limit: something left running may print without end.)
    const KEEP: usize = 16 << 20;
    let mut out: Vec<u8> = vec![];
    let mut err: Vec<u8> = vec![];
    let mut line_start = 0;
    let mut take = |(is_err, chunk): (bool, Vec<u8>)| {
        if is_err {
            if err.len() < KEEP {
                err.extend_from_slice(&chunk);
            }
            return;
        }
        if out.len() >= KEEP {
            return;
        }
        out.extend_from_slice(&chunk);
        while let Some(i) = out[line_start..].iter().position(|b| *b == b'\n') {
            let line = String::from_utf8_lossy(&out[line_start..line_start + i]).into_owned();
            on_line(line.trim_end_matches('\r'));
            line_start += i + 1;
        }
    };
    let stopped = || cancel.load(Ordering::Relaxed);
    let code = loop {
        if stopped() {
            tree.kill(&mut child);
            let _ = child.wait();
            return Err(tr("Cancelled.", "Abgebrochen.").into());
        }
        match rx.recv_timeout(Duration::from_millis(20)) {
            Ok(chunk) => take(chunk),
            Err(RecvTimeoutError::Disconnected) => std::thread::sleep(Duration::from_millis(20)),
            Err(RecvTimeoutError::Timeout) => {}
        }
        // (Also while output keeps coming: it may come from something the program started.)
        match child.try_wait() {
            Ok(Some(st)) => break st.code().unwrap_or(-1),
            Ok(None) => {}
            Err(e) => return Err(e.to_string()),
        }
    };
    // What it printed last. Something it started in the background may keep its output open
    // for as long as that runs (a hook's "notify &"): that is waited for only a moment.
    let until = Instant::now() + Duration::from_secs(2);
    let mut ended = false;
    while Instant::now() < until {
        match rx.recv_timeout(Duration::from_millis(15)) {
            Ok(chunk) => take(chunk),
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
        if stopped() && !ended {
            ended = true;
            tree.end();
        }
    }
    for chunk in rx.try_iter().take(64) {
        take(chunk);
    }
    drop(take);
    if line_start < out.len() {
        let rest = String::from_utf8_lossy(&out[line_start..]).into_owned();
        on_line(rest.trim_end_matches('\r'));
    }
    if stopped() {
        return Err(tr("Cancelled.", "Abgebrochen.").into());
    }
    Ok(Proc { code, out, err: String::from_utf8_lossy(&err).trim().to_string() })
}

/// How many files one curl call uploads: before each part, the files are checked again.
const UPLOAD_PART: usize = 200;

/// The folder whose `.ssh/known_hosts` curl checks an SFTP server's key against: the first
/// that has one, where curl looks (its own CURL_HOME, the home folder; on Windows also
/// USERPROFILE and APPDATA).
fn known_hosts_home(get: &dyn Fn(&str) -> Option<std::ffi::OsString>) -> Option<PathBuf> {
    let var = |k: &str| get(k).filter(|v| !v.is_empty()).map(PathBuf::from);
    let mut homes: Vec<PathBuf> = ["CURL_HOME", "HOME"].iter().filter_map(|k| var(k)).collect();
    if cfg!(windows) {
        homes.extend(var("USERPROFILE"));
        homes.extend(var("APPDATA"));
        homes.extend(var("USERPROFILE").map(|p| p.join("Application Data")));
    }
    // (Only one curl can read: a list it can't open is no list.)
    homes.into_iter().find(|h| {
        let f = h.join(".ssh").join("known_hosts");
        f.is_file() && std::fs::File::open(&f).is_ok()
    })
}

/// Whether a path comes through the ANSI code page unchanged: Git for Windows' curl reads
/// paths and its environment in it, so other letters would turn into "?".
#[cfg(windows)]
fn ansi_safe(s: &std::ffi::OsStr) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Globalization::{GetACP, WideCharToMultiByte, CP_ACP, WC_NO_BEST_FIT_CHARS};
    let wide: Vec<u16> = s.encode_wide().collect();
    // SAFETY: plain query without arguments.
    if wide.is_empty() || unsafe { GetACP() } == 65001 {
        return true;
    }
    let mut lost: windows_sys::core::BOOL = 0;
    // SAFETY: `wide` holds the given number of characters; with no output buffer only the
    // length is worked out, and `lost` is a valid place for the flag.
    let n = unsafe { WideCharToMultiByte(CP_ACP, WC_NO_BEST_FIT_CHARS, wide.as_ptr(), wide.len() as i32, std::ptr::null_mut(), 0, std::ptr::null(), &mut lost) };
    n > 0 && lost == 0
}

/// A folder or file as Git for Windows' curl can read it: as it is, or by its short (8.3) name.
#[cfg(windows)]
fn ansi_path(p: &Path) -> Option<PathBuf> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;
    if ansi_safe(p.as_os_str()) {
        return Some(p.to_path_buf());
    }
    let wide: Vec<u16> = p.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut buf = vec![0u16; 1024];
    // SAFETY: `wide` ends with a NUL; `buf` has room for the number of characters given.
    let n = unsafe { GetShortPathNameW(wide.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if n == 0 || n >= buf.len() {
        return None;
    }
    let short = PathBuf::from(std::ffi::OsString::from_wide(&buf[..n]));
    ansi_safe(short.as_os_str()).then_some(short)
}

/// A file curl gets on its command line (key, certificate). A curl that reads names in the ANSI
/// code page (`ansi`) gets it in a form it can read; when there is none, nothing is sent, as a
/// garbled path would fail as something else (a key as a refused login).
fn curl_path(p: String, ansi: bool) -> Result<String, String> {
    #[cfg(windows)]
    if ansi {
        return ansi_path(Path::new(&p)).map(|s| s.to_string_lossy().into_owned()).ok_or_else(|| {
            if !Path::new(&p).exists() {
                return trs(format!("The file {p} was not found."), format!("Die Datei {p} wurde nicht gefunden."));
            }
            trs(
                format!("Git for Windows' curl can't read the file {p}: its path has letters it can't read. Copy the file into a folder with a plain name and give the new path."),
                format!("Das curl von Git for Windows kann die Datei {p} nicht lesen: Ihr Pfad hat Buchstaben, die es nicht lesen kann. Kopiere die Datei in einen Ordner mit einfachem Namen und gib den neuen Pfad an."),
            )
        });
    }
    let _ = ansi;
    Ok(p)
}

/// How to note a server's key with ssh; with `rsa` its RSA key (Git for Windows' curl checks
/// only RSA keys, while ssh notes another type first). The port only when it isn't 22.
fn ssh_command(host: &str, port: Option<&str>, user: &str, rsa: bool) -> String {
    let rsa = if rsa { "-o HostKeyAlgorithms=rsa-sha2-512,rsa-sha2-256 " } else { "" };
    let port = port.filter(|p| *p != "22").map(|p| format!("-p {p} ")).unwrap_or_default();
    let at = if user.is_empty() { String::new() } else { format!("{user}@") };
    format!("ssh {rsa}{port}{at}{host}")
}

/// SFTP: the folder handed to curl as CURL_HOME, so that it checks the server's key against
/// exactly that `.ssh/known_hosts`. Without any such file curl checks nothing and logs in to
/// whatever answers, so then nothing is sent; the same when curl couldn't read the folder's
/// name (`ansi`: a curl that reads names in the ANSI code page). None when no key is checked
/// (FTP, or the check switched off).
fn ssh_home(remote: &Remote, user: &str, insecure: bool, ansi: bool, get: &dyn Fn(&str) -> Option<std::ffi::OsString>) -> Result<Option<PathBuf>, String> {
    if remote.scheme != Scheme::Sftp || insecure {
        return Ok(None);
    }
    let Some(home) = known_hosts_home(get) else {
        let (host, port) = split_port(&remote.host);
        let cmd = ssh_command(&host, port.as_deref(), user, cfg!(windows));
        return Err(trs(
            format!("The server's SSH key can't be checked: this computer has no list of known server keys (.ssh/known_hosts in your user folder), and without one the login would go to whatever server answers. Connect once with \"{cmd}\" and accept the key after comparing its fingerprint with the one your host gives; or switch off the check in the settings."),
            format!("Der SSH-Schlüssel des Servers lässt sich nicht prüfen: Auf diesem Computer gibt es keine Liste bekannter Serverschlüssel (.ssh/known_hosts im Benutzerordner), und ohne sie ginge die Anmeldung an jeden Server, der antwortet. Verbinde dich einmal mit „{cmd}“ und nimm den Schlüssel an, nachdem du seinen Fingerabdruck mit dem deines Anbieters verglichen hast; oder schalte die Prüfung in den Einstellungen aus."),
        ));
    };
    #[cfg(windows)]
    if ansi {
        return ansi_path(&home).map(Some).ok_or_else(|| {
            trs(
                format!("Git for Windows' curl can't read the list of known server keys in {}: the folder's name has letters it can't read. Put a copy of .ssh\\known_hosts into a folder with a plain name and set the environment variable CURL_HOME to that folder.", home.display()),
                format!("Das curl von Git for Windows kann die Liste bekannter Serverschlüssel in {} nicht lesen: Der Name des Ordners hat Buchstaben, die es nicht lesen kann. Lege eine Kopie von .ssh\\known_hosts in einen Ordner mit einfachem Namen und setze die Umgebungsvariable CURL_HOME auf diesen Ordner.", home.display()),
            )
        });
    }
    let _ = ansi;
    Ok(Some(home))
}

/// "host:port" taken apart ("[::1]:22" too).
fn split_port(host: &str) -> (String, Option<String>) {
    if let Some((h, rest)) = host.strip_prefix('[').and_then(|r| r.split_once(']')) {
        return (h.to_string(), rest.strip_prefix(':').filter(|p| !p.is_empty()).map(String::from));
    }
    match host.rsplit_once(':') {
        Some((h, p)) if !h.contains(':') && !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()) => (h.to_string(), Some(p.to_string())),
        _ => (host.to_string(), None),
    }
}

/// A login on a server: what curl needs for every transfer.
#[derive(Clone)]
pub struct Conn {
    pub remote: Remote,
    pub user: String,
    password: String,
    /// Goes to curl on standard input (it may hold a password).
    proxy: String,
    curl: Curl,
    /// Options for the kind of server (TLS, keys, passive mode).
    proto: Vec<String>,
    /// SFTP: logs in with a key file (a refused login may come from it).
    key: bool,
    /// SFTP: the folder with the `.ssh/known_hosts` that curl checks the server's key against.
    curl_home: Option<PathBuf>,
    /// The file that holds the uploaded commit.
    pub log_file: String,
}

/// Whether curl's text for an SSH session that could not be set up names the key exchange:
/// libssh2 reports every method or server key type the two sides don't share as "Unable to
/// exchange encryption keys".
fn key_exchange_failed(stderr: &str) -> bool {
    let s = stderr.to_ascii_lowercase();
    ["exchange encryption keys", "key exchange", "kex", "host key", "hostkey"].iter().any(|w| s.contains(w))
}

/// curl's exit code as a sentence. The server and `user` go into advice about ssh; `key`: SFTP
/// logs in with a key file.
fn curl_error(code: i32, stderr: &str, remote: &Remote, user: &str, key: bool, password: bool) -> super::ConnErr {
    use super::ConnErr::{Login, Other};
    let scheme = remote.scheme;
    let detail = if stderr.is_empty() { String::new() } else { format!(" ({stderr})") };
    let (host, port) = split_port(&remote.host);
    match code {
        // curl tries the password after a key it can't use or the server doesn't take, so either
        // may be what failed.
        67 if scheme == Scheme::Sftp && key && password => Login(trs(
            format!("The server refused the login: the password may be wrong, or the server doesn't accept the SSH key or this curl can't use it.{}{detail}", if cfg!(windows) { " Git for Windows' curl uses only RSA keys in PEM format; Ed25519 and ECDSA keys don't work with it." } else { "" }),
            format!("Der Server hat die Anmeldung abgelehnt: Das Passwort kann falsch sein, oder der Server nimmt den SSH-Schlüssel nicht an oder dieses curl kann ihn nicht verwenden.{}{detail}", if cfg!(windows) { " Das curl von Git for Windows verwendet nur RSA-Schlüssel im PEM-Format; Ed25519- und ECDSA-Schlüssel gehen damit nicht." } else { "" }),
        )),
        67 if scheme == Scheme::Sftp && key => Login(trs(
            format!("The server refused the login. It may be the SSH key: the server doesn't accept it, or this curl can't use it.{} You can still log in with a password.{detail}", if cfg!(windows) { " Git for Windows' curl uses only RSA keys in PEM format; Ed25519 and ECDSA keys don't work with it. Convert a copy of an RSA key with ssh-keygen -p -m PEM -f <copy> (new passphrase empty) and give the copy as the SSH key." } else { "" }),
            format!("Der Server hat die Anmeldung abgelehnt. Das kann am SSH-Schlüssel liegen: Der Server nimmt ihn nicht an, oder dieses curl kann ihn nicht verwenden.{} Mit einem Passwort kannst du dich weiterhin anmelden.{detail}", if cfg!(windows) { " Das curl von Git for Windows verwendet nur RSA-Schlüssel im PEM-Format; Ed25519- und ECDSA-Schlüssel gehen damit nicht. Wandle eine Kopie eines RSA-Schlüssels mit ssh-keygen -p -m PEM -f <Kopie> um (neue Passphrase leer) und gib die Kopie als SSH-Schlüssel an." } else { "" }),
        )),
        67 => Login(tr("The server refused the user name or password.", "Der Server hat Benutzername oder Passwort abgelehnt.").into()),
        6 => Other(trs(format!("The server name was not found.{detail}"), format!("Der Servername wurde nicht gefunden.{detail}"))),
        5 => Other(trs(format!("The proxy's name was not found.{detail}"), format!("Der Name des Proxys wurde nicht gefunden.{detail}"))),
        7 => Other(trs(format!("No connection to the server.{detail}"), format!("Keine Verbindung zum Server.{detail}"))),
        28 => Other(trs(format!("The server did not answer in time.{detail}"), format!("Der Server hat nicht rechtzeitig geantwortet.{detail}"))),
        56 => Other(trs(format!("The connection broke off, or the proxy refused it.{detail}"), format!("Die Verbindung ist abgebrochen, oder der Proxy hat sie abgelehnt.{detail}"))),
        35 | 58 | 59 | 77 | 80 | 83 | 90 | 91 => Other(trs(format!("The secure connection failed.{detail}"), format!("Die sichere Verbindung ist gescheitert.{detail}"))),
        // (curl before 7.62 reports an unknown SSH key as 51.)
        51 | 60 if scheme == Scheme::Sftp => {
            let cmd = ssh_command(&host, port.as_deref(), user, cfg!(windows));
            Other(trs(
                format!("The server's SSH key is not known on this computer (~/.ssh/known_hosts). Connect once with \"{cmd}\" to accept it{}, or switch off the check.{detail}", if cfg!(windows) { " (Git for Windows' curl checks only RSA keys)" } else { "" }),
                format!("Der SSH-Schlüssel des Servers ist auf diesem Computer nicht bekannt (~/.ssh/known_hosts). Verbinde dich einmal mit „{cmd}“, um ihn anzunehmen{}, oder schalte die Prüfung aus.{detail}", if cfg!(windows) { " (das curl von Git for Windows prüft nur RSA-Schlüssel)" } else { "" }),
            ))
        }
        // libssh2 without the key type known_hosts names first (Git for Windows' checks only RSA).
        79 if scheme == Scheme::Sftp && stderr.contains("method") => {
            let cmd = ssh_command(&host, port.as_deref(), user, true);
            // (known_hosts notes a server on another port than 22 as "[host]:port".)
            let remove = match port.filter(|p| p != "22") {
                Some(p) => format!("ssh-keygen -R \"[{host}]:{p}\""),
                None => format!("ssh-keygen -R {host}"),
            };
            Other(trs(
                format!("This curl can't check the type of key .ssh/known_hosts names for the server (Git for Windows' curl checks only RSA keys). Remove the server's lines ({remove}) and connect once with \"{cmd}\" to note its RSA key; or switch off the check.{}{detail}", if cfg!(windows) { " A server without an RSA key can't be reached with Git for Windows' curl: use FTPES (ftpes://) there." } else { "" }),
                format!("Dieses curl kann die Art von Schlüssel nicht prüfen, die .ssh/known_hosts für den Server nennt (das curl von Git for Windows prüft nur RSA-Schlüssel). Entferne die Zeilen des Servers ({remove}) und verbinde dich einmal mit „{cmd}“, um seinen RSA-Schlüssel einzutragen; oder schalte die Prüfung aus.{}{detail}", if cfg!(windows) { " Einen Server ohne RSA-Schlüssel erreicht das curl von Git for Windows nicht: Nimm dort FTPES (ftpes://)." } else { "" }),
            ))
        }
        // The server offers no key exchange method, server key type or cipher this curl knows.
        2 if scheme == Scheme::Sftp && key_exchange_failed(stderr) => Other(trs(
            format!("The server and this curl have no key exchange method, type of server key or cipher in common{}. The server can allow the diffie-hellman methods again, which OpenSSH 10 switched off by default, e.g. with \"KexAlgorithms +diffie-hellman-group14-sha256\" in its sshd_config; or use FTPES (ftpes://) instead.{detail}", if cfg!(windows) { " (Git for Windows' curl offers only diffie-hellman-group14/16/18 and diffie-hellman-group-exchange, with RSA server keys)" } else { "" }),
            format!("Der Server und dieses curl haben kein Verfahren für den Schlüsselaustausch, keine Art von Serverschlüssel oder keine Verschlüsselung gemeinsam{}. Der Server kann die diffie-hellman-Verfahren wieder erlauben, die OpenSSH 10 standardmäßig abgeschaltet hat, z. B. mit „KexAlgorithms +diffie-hellman-group14-sha256“ in seiner sshd_config; oder nimm stattdessen FTPES (ftpes://).{detail}", if cfg!(windows) { " (das curl von Git for Windows bietet nur diffie-hellman-group14/16/18 und diffie-hellman-group-exchange an, mit RSA-Serverschlüsseln)" } else { "" }),
        )),
        // A server that wants the login's TLS session reused on every data connection refuses
        // others (vsftpd's require_ssl_reuse).
        18 if stderr.contains("522") => Other(trs(
            format!("The server refused a data connection because it did not reuse the TLS session of the login. Some files may be on the server already; it keeps the commit it had, so the next upload sends them again.{detail}"),
            format!("Der Server hat eine Datenverbindung abgelehnt, weil sie die TLS-Sitzung der Anmeldung nicht wiederverwendet hat. Einige Dateien können schon auf dem Server sein; er behält den Commit, den er hatte, und der nächste Upload sendet sie noch einmal.{detail}"),
        )),
        51 | 60 => Other(trs(format!("The server's certificate could not be verified. Give a certificate file, or switch off the check.{detail}"), format!("Das Zertifikat des Servers konnte nicht geprüft werden. Gib eine Zertifikatsdatei an oder schalte die Prüfung aus.{detail}"))),
        64 => Other(trs(format!("The server doesn't offer TLS (ftpes://). Use ftp:// if you really want to send the password unencrypted.{detail}"), format!("Der Server bietet kein TLS an (ftpes://). Nimm ftp://, wenn das Passwort wirklich unverschlüsselt übertragen werden soll.{detail}"))),
        1 => Other(trs(format!("This curl can't do {}.{detail}", scheme.name().to_uppercase()), format!("Dieses curl kann kein {}.{detail}", scheme.name().to_uppercase()))),
        9 => Other(trs(format!("The server denied access to the folder.{detail}"), format!("Der Server verweigert den Zugriff auf den Ordner.{detail}"))),
        25 => Other(trs(format!("The server refused a file.{detail}"), format!("Der Server hat eine Datei abgelehnt.{detail}"))),
        26 => Other(trs(format!("A file here could not be read.{detail}"), format!("Eine Datei hier konnte nicht gelesen werden.{detail}"))),
        _ => Other(trs(format!("curl failed (exit code {code}).{detail}"), format!("curl ist gescheitert (Exit-Code {code}).{detail}"))),
    }
}

/// Whether curl's exit code for reading the log file means "no such file (or folder)": 78 for
/// both; for FTP also a folder that can't be entered (9), as git-ftp counts it. On SFTP, 9 means
/// that access was denied.
fn no_such_file(code: i32, scheme: Scheme) -> bool {
    code == 78 || (code == 9 && scheme != Scheme::Sftp)
}

pub fn expand_home(p: &str) -> String {
    let home = std::env::var_os("USERPROFILE").filter(|_| cfg!(windows)).or_else(|| std::env::var_os("HOME")).map(|h| h.to_string_lossy().into_owned());
    match (p.strip_prefix("~/").or_else(|| p.strip_prefix("~\\")), home) {
        (Some(rest), Some(h)) => Path::new(&h).join(rest).to_string_lossy().into_owned(),
        _ => p.to_string(),
    }
}

/// A new folder of our own in the temp folder (only we may read it), removed again on drop.
pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new(what: &str) -> Result<TempDir, String> {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        for _ in 0..50 {
            let n = N.fetch_add(1, Ordering::Relaxed);
            let p = std::env::temp_dir().join(format!("yagui-ftp-{what}-{}-{n}-{:x}", std::process::id(), nanos.wrapping_mul(n as u128 + 1)));
            #[cfg(unix)]
            let b = {
                use std::os::unix::fs::DirBuilderExt;
                let mut b = std::fs::DirBuilder::new();
                b.mode(0o700);
                b
            };
            #[cfg(not(unix))]
            let b = std::fs::DirBuilder::new();
            // `create`, not `create_dir_all`: a folder someone else made first is not taken.
            match b.create(&p) {
                Ok(()) => return Ok(TempDir(p)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.to_string()),
            }
        }
        Err(tr("No temporary folder could be made.", "Es ließ sich kein temporärer Ordner anlegen.").into())
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub struct ConnSettings<'a> {
    pub user: &'a str,
    pub password: &'a str,
    pub key: &'a str,
    pub pubkey: &'a str,
    pub cacert: &'a str,
    pub insecure: bool,
    pub active: bool,
    pub disable_epsv: bool,
    pub proxy: &'a str,
    pub log_file: &'a str,
}

/// curl's options for the kind of server: TLS, certificate, keys, active or passive. `ansi`: a
/// curl that reads names in the ANSI code page, which gets the files in a form it can read.
fn proto_args(sch: Scheme, s: &ConnSettings, ansi: bool, schannel: Option<(u32, u32)>) -> Result<Vec<String>, String> {
    let mut a: Vec<String> = vec![];
    if sch == Scheme::Ftpes {
        // TLS or nothing: never fall back to sending the password in the clear.
        a.push("--ssl-reqd".into());
    }
    if matches!(sch, Scheme::Ftps | Scheme::Ftpes) && !s.cacert.trim().is_empty() {
        a.extend(["--cacert".into(), curl_path(expand_home(s.cacert.trim()), ansi)?]);
    }
    if let Some(v) = schannel.filter(|_| matches!(sch, Scheme::Ftps | Scheme::Ftpes)) {
        // With a certificate file (an own CA) Schannel also wants to know whether it was
        // revoked, and refuses a certificate that names no place to ask (test and in-house
        // certificates don't): it is asked where the certificate names one.
        if !s.cacert.trim().is_empty() && v >= (7, 70) {
            a.push("--ssl-revoke-best-effort".into());
        }
        // With TLS 1.3 Schannel does not always reuse the login's TLS session for a data
        // connection, and servers that require that (vsftpd does by default) refuse those
        // transfers (522); with TLS 1.2 it does every time.
        if v >= (7, 54) {
            a.extend(["--tls-max".into(), "1.2".into()]);
        }
    }
    if sch == Scheme::Sftp && !s.key.trim().is_empty() {
        let key = expand_home(s.key.trim());
        // Without a public key file given, the one next to the private key (as git-ftp does).
        let public = if s.pubkey.trim().is_empty() { format!("{key}.pub") } else { expand_home(s.pubkey.trim()) };
        a.extend(["--key".into(), curl_path(key, ansi)?]);
        if Path::new(&public).is_file() {
            a.extend(["--pubkey".into(), curl_path(public, ansi)?]);
        }
    }
    if s.insecure {
        a.push("--insecure".into());
    }
    if sch != Scheme::Sftp {
        if s.active {
            a.extend(["--ftp-port".into(), "-".into()]);
        } else if s.disable_epsv {
            a.push("--disable-epsv".into());
        }
    }
    // Through an HTTP proxy (also one from the environment, like ftp_proxy), curl would turn FTP
    // into "FTP over HTTP": no TLS, the login sent to the proxy, no commands such as deleting,
    // and errors reported as success. A tunnel keeps the real protocol; without a proxy this
    // does nothing.
    a.push("--proxytunnel".into());
    Ok(a)
}

impl Conn {
    pub fn new(remote: Remote, s: &ConnSettings) -> Result<Conn, super::ConnErr> {
        let curl = find_curl(remote.scheme).map_err(super::ConnErr::Other)?;
        let ansi = !curl.unicode_names();
        let curl_home = ssh_home(&remote, s.user, s.insecure, ansi, &|k| std::env::var_os(k)).map_err(super::ConnErr::Other)?;
        let proto = proto_args(remote.scheme, s, ansi, curl.schannel()).map_err(super::ConnErr::Other)?;
        let key = remote.scheme == Scheme::Sftp && !s.key.trim().is_empty();
        let log_file = if s.log_file.trim().is_empty() { super::LOG_FILE.to_string() } else { s.log_file.trim().to_string() };
        Ok(Conn { remote, user: s.user.to_string(), password: s.password.to_string(), proxy: s.proxy.trim().to_string(), curl, proto, key, curl_home, log_file })
    }

    /// The same login for another folder (a submodule's), with its own log file.
    pub fn for_folder(&self, remote: Remote, log_file: &str) -> Conn {
        Conn { remote, log_file: log_file.to_string(), ..self.clone() }
    }

    /// The address as hooks get it: with the user, the password as `***`.
    pub fn hook_url(&self) -> String {
        let login = if self.user.is_empty() { String::new() } else { format!("{}:***@", self.user) };
        format!("{}://{login}{}/{}", self.remote.scheme.name(), self.remote.host, self.remote.path)
    }

    /// The proxy as shown (a password in it as dots), or "" without one.
    pub fn shown_proxy(&self) -> String {
        mask_url(&self.proxy)
    }

    /// curl with the options every call has; the login and the rest come on standard input.
    fn command(&self, cwd: &Path, args: &[String]) -> (std::process::Command, String) {
        let mut all: Vec<String> = ["-q", "-sS", "--globoff", "--connect-timeout", "30"].iter().map(|s| s.to_string()).collect();
        all.extend(self.proto.iter().cloned());
        if self.user.is_empty() {
            all.push("--netrc-optional".into());
        }
        all.extend(args.iter().cloned());
        all.extend(["--config".into(), "-".into()]);
        let shown = format!("curl {}", all.iter().map(|a| crate::catalog::quote_for_display(a)).collect::<Vec<_>>().join(" "));
        let mut c = crate::git::base_command(&self.curl.path.to_string_lossy(), Some(cwd));
        c.args(&all);
        // (With -q curl reads no settings file there; only the known server keys.)
        if let Some(h) = &self.curl_home {
            c.env("CURL_HOME", h);
        }
        (c, shown)
    }

    /// The config text for standard input: the login and proxy, then `body`.
    fn config(&self, body: &str) -> Vec<u8> {
        let mut s = String::new();
        if !self.user.is_empty() {
            s.push_str(&format!("user = {}\n", cfg_quote(&format!("{}:{}", self.user, self.password))));
        }
        if !self.proxy.is_empty() {
            s.push_str(&format!("proxy = {}\n", cfg_quote(&self.proxy)));
        }
        s.push_str(body);
        s.into_bytes()
    }

    /// Reads a file of the folder; None if there is no such file (or folder).
    pub fn read(&self, rel: &str, cancel: &AtomicBool) -> Result<Option<Vec<u8>>, super::ConnErr> {
        let (cmd, _) = self.command(&std::env::temp_dir(), &[self.remote.file_url(rel)]);
        let p = exec(cmd, self.config(""), cancel, |_| {}).map_err(super::ConnErr::Other)?;
        match p.code {
            0 => Ok(Some(p.out)),
            c if no_such_file(c, self.remote.scheme) => Ok(None),
            c => Err(curl_error(c, &p.err, &self.remote, &self.user, self.key, !self.password.is_empty())),
        }
    }

    /// The commit noted on the server; None if nothing was uploaded yet.
    pub fn read_deployed(&self, cancel: &AtomicBool) -> Result<Option<String>, super::ConnErr> {
        Ok(self.read(&self.log_file, cancel)?.map(|b| clean_log(&b)).filter(|s| !s.is_empty()))
    }

    /// Uploads (local path relative to `cwd`, name in the folder); creates folders as needed.
    /// The files go in parts; `ready` is asked right before each part (curl reads a file only
    /// when it gets to it, so whatever is checked before should still hold then).
    pub fn upload(&self, cwd: &Path, files: &[(String, String)], ready: &dyn Fn(&[(String, String)]) -> Result<(), String>, log: &dyn Fn(&str), cancel: &AtomicBool) -> Result<(), String> {
        for part in files.chunks(UPLOAD_PART) {
            ready(part)?;
            let (plain, other): (Vec<&(String, String)>, Vec<&(String, String)>) = part.iter().partition(|(local, _)| local.is_ascii() || self.curl.unicode_names());
            if !plain.is_empty() {
                self.upload_batch(cwd, &plain.into_iter().cloned().collect::<Vec<_>>(), log, cancel)?;
            }
            if !other.is_empty() {
                // This curl would read these names in the wrong code page: upload copies with
                // plain names instead.
                let tmp = TempDir::new("names")?;
                let mut copies = vec![];
                for (i, (local, name)) in other.into_iter().enumerate() {
                    let n = format!("{i}");
                    std::fs::copy(cwd.join(local), tmp.0.join(&n)).map_err(|e| format!("{local}: {e}"))?;
                    copies.push((n, name.clone()));
                }
                self.upload_batch(&tmp.0, &copies, log, cancel)?;
            }
        }
        Ok(())
    }

    fn upload_batch(&self, cwd: &Path, files: &[(String, String)], log: &dyn Fn(&str), cancel: &AtomicBool) -> Result<(), String> {
        let mut body = String::new();
        let mut names = std::collections::HashMap::new();
        for (local, name) in files {
            let url = self.remote.file_url(name);
            // "./" in front: a file called "-" would otherwise be read from standard input.
            body.push_str(&format!("upload-file = {}\nurl = {}\n", cfg_quote(&format!("./{local}")), cfg_quote(&url)));
            names.insert(url, name.clone());
        }
        let (cmd, shown) = self.command(cwd, &["--ftp-create-dirs".into(), "--fail-early".into(), "--write-out".into(), "%{url_effective}\\n".into()]);
        log(&trs(format!("> {shown}   (login and {} file(s) on standard input)", files.len()), format!("> {shown}   (Anmeldung und {} Datei(en) über die Standardeingabe)", files.len())));
        let p = exec(cmd, self.config(&body), cancel, |line| {
            if !line.trim().is_empty() {
                log(&format!("  ↑ {}", names.get(line.trim()).cloned().unwrap_or_else(|| line.trim().to_string())));
            }
        })?;
        if p.code != 0 {
            return Err(curl_error(p.code, &p.err, &self.remote, &self.user, self.key, !self.password.is_empty()).text().to_string());
        }
        Ok(())
    }

    /// Deletes files of the folder; one that is gone already doesn't stop the others.
    pub fn delete(&self, names: &[String], log: &dyn Fn(&str), cancel: &AtomicBool) -> Result<(), String> {
        if names.is_empty() {
            return Ok(());
        }
        let mut body = String::new();
        for n in names {
            body.push_str(&format!("quote = {}\n", cfg_quote(&self.remote.delete_command(n))));
            log(&format!("  ✕ {n}"));
        }
        // Only log in and send the commands: no listing (which a server may refuse).
        let (cmd, shown) = self.command(&std::env::temp_dir(), &["--head".into(), self.remote.login_url()]);
        log(&trs(format!("> {shown}   (login and {} delete command(s) on standard input)", names.len()), format!("> {shown}   (Anmeldung und {} Löschbefehl(e) über die Standardeingabe)", names.len())));
        let p = exec(cmd, self.config(&body), cancel, |_| {})?;
        if p.code != 0 {
            return Err(curl_error(p.code, &p.err, &self.remote, &self.user, self.key, !self.password.is_empty()).text().to_string());
        }
        Ok(())
    }

    /// Writes a file of the folder with this text.
    pub fn put_text(&self, name: &str, text: &str, log: &dyn Fn(&str), cancel: &AtomicBool) -> Result<(), String> {
        let tmp = TempDir::new("put")?;
        std::fs::write(tmp.0.join("content"), text).map_err(|e| e.to_string())?;
        self.upload_batch(&tmp.0, &[("content".into(), name.to_string())], log, cancel)
    }

    /// Notes the commit on the server, as git-ftp does: its id and a line end.
    pub fn write_deployed(&self, sha: &str, log: &dyn Fn(&str), cancel: &AtomicBool) -> Result<(), String> {
        self.put_text(&self.log_file.clone(), &format!("{sha}\n"), log, cancel)
    }
}

/// The commit in a log file as read from the server: its first line, without control
/// characters, at most 100 characters (the file may hold anything).
pub fn clean_log(b: &[u8]) -> String {
    let text = String::from_utf8_lossy(b);
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    line.chars().filter(|c| !c.is_control()).take(100).collect()
}

/// Percent-encodes a path for a URL: everything but letters, digits, `-._~` and `/`.
pub fn encode_path(p: &str) -> String {
    let mut out = String::with_capacity(p.len());
    for b in p.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'/') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// A value for curl's config format: in double quotes, with `\` and `"` escaped.
pub fn cfg_quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remote(url: &str, root: &str) -> Remote {
        parse_url(url, root).unwrap().0
    }

    #[test]
    fn addresses_are_read_like_git_ftp_does() {
        assert_eq!(remote("ftp://example.com/public_html", ""), Remote { scheme: Scheme::Ftp, host: "example.com".into(), path: "public_html/".into() });
        assert_eq!(remote("example.com", ""), Remote { scheme: Scheme::Ftp, host: "example.com".into(), path: "".into() });
        assert_eq!(remote("example.com:2121/www", ""), Remote { scheme: Scheme::Ftp, host: "example.com:2121".into(), path: "www/".into() });
        assert_eq!(remote("FTPES://Host/a/b/", ""), Remote { scheme: Scheme::Ftpes, host: "Host".into(), path: "a/b/".into() });
        assert_eq!(remote("ftps://h:990", "").path, "");
        assert_eq!(remote("ftp://h/", "").path, "");
        assert_eq!(remote("sftp://h/~/public_html", ""), Remote { scheme: Scheme::Sftp, host: "h".into(), path: "~/public_html/".into() });
        assert_eq!(remote("ftp://h//abs/dir", "").path, "/abs/dir/");
        assert_eq!(remote("ftp://[::1]:2121/x", "").host, "[::1]:2121");
        assert_eq!(remote("ftp://h/my%20site", "").path, "my site/");
        // The remote root goes in front of the folder of the address.
        assert_eq!(remote("ftp://h/x", "htdocs").path, "htdocs/x/");
        assert_eq!(remote("ftp://h", "htdocs/").path, "htdocs/");
        assert_eq!(remote("  ftp://h/x  ", "").path, "x/");
        for bad in ["", "http://h/x", "ftp:///x", "scp://h/x", "ftp://h/a%0Db"] {
            assert!(parse_url(bad, "").is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_login_in_the_address_is_taken_apart() {
        let (r, l) = parse_url("ftp://user:p%40ss:w@h.example/x", "").unwrap();
        assert_eq!(r.host, "h.example");
        assert_eq!(l, Login { user: Some("user".into()), password: Some("p@ss:w".into()) });
        let (_, l) = parse_url("sftp://deploy@h/x", "").unwrap();
        assert_eq!(l, Login { user: Some("deploy".into()), password: None });
        assert_eq!(parse_url("ftp://h/x", "").unwrap().1, Login::default());
    }

    #[test]
    fn a_password_in_an_address_is_shown_as_dots() {
        assert_eq!(mask_url("ftp://bob:s3cret@h/x"), "ftp://bob:••••@h/x");
        assert_eq!(mask_url("http://u:p@proxy:8080"), "http://u:••••@proxy:8080");
        assert_eq!(mask_url("sftp://deploy@h/x"), "sftp://deploy@h/x");
        assert_eq!(mask_url("h/x"), "h/x");
        assert_eq!(mask_url(""), "");
    }

    #[test]
    fn file_urls_are_encoded_and_ftpes_is_ftp_for_curl() {
        let r = Remote { scheme: Scheme::Ftp, host: "h".into(), path: "site/".into() };
        assert_eq!(r.file_url("dir/Über uns.html"), "ftp://h/site/dir/%C3%9Cber%20uns.html");
        assert_eq!(r.file_url("a#b?c%d[1].txt"), "ftp://h/site/a%23b%3Fc%25d%5B1%5D.txt");
        assert_eq!(r.login_url(), "ftp://h/");
        let e = Remote { scheme: Scheme::Ftpes, host: "h:21".into(), path: "".into() };
        assert_eq!(e.file_url(".git-ftp.log"), "ftp://h:21/.git-ftp.log");
        let s = Remote { scheme: Scheme::Sftp, host: "h".into(), path: "~/www/".into() };
        assert_eq!(s.file_url("a.txt"), "sftp://h/~/www/a.txt");
        let a = Remote { scheme: Scheme::Ftps, host: "h".into(), path: "/var/www/".into() };
        assert_eq!(a.file_url("a.txt"), "ftps://h//var/www/a.txt");
        assert_eq!(encode_path("a-b._~/c d"), "a-b._~/c%20d");
    }

    #[test]
    fn deleting_uses_the_folder_from_the_login_folder() {
        let f = Remote { scheme: Scheme::Ftp, host: "h".into(), path: "site/".into() };
        assert_eq!(f.delete_command("a b.txt"), "*DELE site/a b.txt");
        // SFTP in the home folder: relative (curl keeps a quoted "/~/" as it is).
        let s = Remote { scheme: Scheme::Sftp, host: "h".into(), path: "~/www/".into() };
        assert_eq!(s.delete_command("a b\"c\\d.txt"), "*rm \"www/a b\\\"c\\\\d.txt\"");
        let abs = Remote { scheme: Scheme::Sftp, host: "h".into(), path: "var/www/".into() };
        assert_eq!(abs.delete_command("x"), "*rm \"/var/www/x\"");
        let abs2 = Remote { scheme: Scheme::Sftp, host: "h".into(), path: "/var/www/".into() };
        assert_eq!(abs2.delete_command("x"), "*rm \"/var/www/x\"");
        let home = Remote { scheme: Scheme::Sftp, host: "h".into(), path: "".into() };
        assert_eq!(home.delete_command("x y"), "*rm \"/x y\"");
        assert_eq!(f.sub("lib/ext").path, "site/lib/ext/");
    }

    #[test]
    fn the_shown_address_has_the_user_but_never_a_password() {
        let r = Remote { scheme: Scheme::Ftpes, host: "h".into(), path: "site/".into() };
        assert_eq!(r.display("bob"), "ftpes://bob@h/site/");
        assert_eq!(r.display(""), "ftpes://h/site/");
    }

    #[test]
    fn options_for_each_kind_of_server() {
        let base = ConnSettings { user: "u", password: "p", key: "", pubkey: "", cacert: "", insecure: false, active: false, disable_epsv: false, proxy: "", log_file: "" };
        let args = |sch: Scheme, s: &ConnSettings| proto_args(sch, s, false, None).unwrap();
        // Always a tunnel through a proxy, so FTP stays FTP.
        assert_eq!(args(Scheme::Ftp, &base), vec!["--proxytunnel"]);
        assert_eq!(args(Scheme::Ftpes, &base), vec!["--ssl-reqd", "--proxytunnel"]);
        let ca = ConnSettings { cacert: "/etc/ca.pem", insecure: true, ..base };
        assert_eq!(args(Scheme::Ftps, &ca), vec!["--cacert", "/etc/ca.pem", "--insecure", "--proxytunnel"]);
        assert_eq!(args(Scheme::Ftp, &ca), vec!["--insecure", "--proxytunnel"]);
        assert_eq!(args(Scheme::Ftp, &ConnSettings { active: true, disable_epsv: true, ..base }), vec!["--ftp-port", "-", "--proxytunnel"]);
        // The proxy goes on standard input, not on the command line.
        assert_eq!(args(Scheme::Ftp, &ConnSettings { disable_epsv: true, proxy: "http://u:p@proxy:1", ..base }), vec!["--disable-epsv", "--proxytunnel"]);
        // SFTP: the key, its public half next to it if there is one; no FTP modes.
        let dir = TempDir::new("keys").unwrap();
        let key = dir.0.join("id_test").to_string_lossy().into_owned();
        assert_eq!(args(Scheme::Sftp, &ConnSettings { key: &key, active: true, ..base }), vec!["--key".to_string(), key.clone(), "--proxytunnel".into()]);
        std::fs::write(format!("{key}.pub"), "ssh-ed25519 AAAA test").unwrap();
        assert_eq!(args(Scheme::Sftp, &ConnSettings { key: &key, ..base }), vec!["--key".to_string(), key.clone(), "--pubkey".into(), format!("{key}.pub"), "--proxytunnel".into()]);
        // A key in the home folder.
        let home = if cfg!(windows) { std::env::var("USERPROFILE").unwrap() } else { std::env::var("HOME").unwrap() };
        assert_eq!(args(Scheme::Sftp, &ConnSettings { key: "~/.ssh/k", ..base })[1], Path::new(&home).join(".ssh/k").to_string_lossy());
    }

    /// `curl -V` names curl's version and, after libcurl/<version>, the TLS library it uses; one
    /// in parentheses is only built in.
    #[test]
    fn curl_names_its_version_and_tls_library() {
        let c = |first: &str| from_version_text(Path::new("curl"), &format!("{first}\nRelease-Date: 2026-01-01\nProtocols: dict file ftp ftps\nFeatures: SSL Unicode\n"));
        assert_eq!(c("curl 8.22.0 (Windows) libcurl/8.22.0 Schannel zlib/1.3.2 WinIDN WinLDAP").schannel(), Some((8, 22)));
        assert_eq!(c("curl 8.7.1 (x86_64-w64-mingw32) libcurl/8.7.1 Schannel zlib/1.3.1 brotli/1.1.0 libssh2/1.11.0").schannel(), Some((8, 7)));
        assert_eq!(c("curl 8.11.0 (x86_64-w64-mingw32) libcurl/8.11.0 OpenSSL/3.4.0 (Schannel) zlib/1.3.1").schannel(), None);
        assert_eq!(c("curl 7.81.0 (x86_64-pc-linux-gnu) libcurl/7.81.0 OpenSSL/3.0.2 zlib/1.2.11").schannel(), None);
        assert_eq!(c("curl 8.7.1 (x86_64-apple-darwin23.0) libcurl/8.7.1 (SecureTransport) LibreSSL/3.3.6 zlib/1.2.12").schannel(), None);
        let w = c("curl 8.22.0 (Windows) libcurl/8.22.0 Schannel");
        assert!(w.can(Scheme::Ftps) && !w.can(Scheme::Sftp) && w.unicode_names());
    }

    /// With Windows' Schannel, FTPS stays on TLS 1.2: with TLS 1.3 a data connection sometimes
    /// does not reuse the login's TLS session, and servers that require that (vsftpd does by
    /// default) refuse those transfers. A certificate file (an own CA) is accepted without a
    /// place to check for revocation, which test and in-house certificates don't name.
    #[test]
    fn ftps_through_schannel_stays_on_tls_1_2() {
        let base = ConnSettings { user: "u", password: "p", key: "", pubkey: "", cacert: "", insecure: false, active: false, disable_epsv: false, proxy: "", log_file: "" };
        let ca = ConnSettings { cacert: "/etc/ca.pem", ..base };
        let args = |sch: Scheme, s: &ConnSettings, v: Option<(u32, u32)>| proto_args(sch, s, false, v).unwrap();
        assert_eq!(args(Scheme::Ftpes, &base, Some((8, 22))), vec!["--ssl-reqd", "--tls-max", "1.2", "--proxytunnel"]);
        assert_eq!(args(Scheme::Ftps, &ca, Some((8, 7))), vec!["--cacert", "/etc/ca.pem", "--ssl-revoke-best-effort", "--tls-max", "1.2", "--proxytunnel"]);
        assert_eq!(args(Scheme::Ftps, &ConnSettings { insecure: true, ..base }, Some((8, 22))), vec!["--tls-max", "1.2", "--insecure", "--proxytunnel"]);
        // A curl too old for an option doesn't get it (--tls-max came with 7.54,
        // --ssl-revoke-best-effort with 7.70).
        assert_eq!(args(Scheme::Ftps, &ca, Some((7, 55))), vec!["--cacert", "/etc/ca.pem", "--tls-max", "1.2", "--proxytunnel"]);
        assert_eq!(args(Scheme::Ftps, &ca, Some((7, 50))), vec!["--cacert", "/etc/ca.pem", "--proxytunnel"]);
        // Other TLS libraries, plain FTP and SFTP stay as they are.
        assert_eq!(args(Scheme::Ftps, &ca, None), vec!["--cacert", "/etc/ca.pem", "--proxytunnel"]);
        assert_eq!(args(Scheme::Ftp, &base, Some((8, 22))), vec!["--proxytunnel"]);
        assert_eq!(args(Scheme::Sftp, &base, Some((8, 22))), vec!["--proxytunnel"]);
    }

    /// A server that wants the login's TLS session reused on data connections (vsftpd's default)
    /// refuses others with 522: said in words, with what it means for the upload.
    #[test]
    fn a_data_connection_refused_for_its_tls_session_is_explained() {
        let r = Remote { scheme: Scheme::Ftpes, host: "h".into(), path: "".into() };
        let err = "curl: (18) server did not report OK, got 522";
        let t = curl_error(18, err, &r, "u", false, false).text().to_string();
        assert!(t.contains("TLS") && (t.contains("again") || t.contains("noch einmal")) && t.ends_with(&format!("({err})")), "{t}");
        // Another broken transfer keeps the plain message.
        let t = curl_error(18, "curl: (18) transfer closed with 3 bytes remaining to read", &r, "u", false, false).text().to_string();
        assert!(!t.contains("TLS"), "{t}");
    }

    #[test]
    fn only_a_missing_file_counts_as_nothing_uploaded() {
        assert!(no_such_file(78, Scheme::Ftp) && no_such_file(78, Scheme::Sftp));
        // FTP: a folder that isn't there yet (CWD refused).
        assert!(no_such_file(9, Scheme::Ftp) && no_such_file(9, Scheme::Ftpes));
        // SFTP: 9 is "access denied"; 19 is any other failed download.
        assert!(!no_such_file(9, Scheme::Sftp));
        assert!(!no_such_file(19, Scheme::Ftp));
        assert!(!no_such_file(67, Scheme::Ftp));
    }

    #[test]
    fn the_log_file_is_read_carefully() {
        assert_eq!(clean_log(b"0123456789abcdef0123456789abcdef01234567\n"), "0123456789abcdef0123456789abcdef01234567");
        assert_eq!(clean_log(b"\r\n  abc123 \r\nsecond line\n"), "abc123");
        assert_eq!(clean_log("ÄÄÄÄ\u{7}x".as_bytes()), "ÄÄÄÄx");
        assert_eq!(clean_log(&[0xff; 500]).chars().count(), 100);
        assert_eq!(clean_log(b""), "");
    }

    #[test]
    fn temp_folders_are_new_each_time() {
        let a = TempDir::new("t").unwrap();
        let b = TempDir::new("t").unwrap();
        assert_ne!(a.0, b.0);
        assert!(a.0.is_dir() && b.0.is_dir());
        let p = a.0.clone();
        drop(a);
        assert!(!p.exists());
    }

    #[test]
    fn the_list_of_known_server_keys_is_looked_for_where_curl_looks() {
        let empty = TempDir::new("home").unwrap();
        let home = TempDir::new("home").unwrap();
        std::fs::create_dir_all(home.0.join(".ssh")).unwrap();
        std::fs::write(home.0.join(".ssh").join("known_hosts"), "h ssh-ed25519 AAAA\n").unwrap();
        let env = |pairs: Vec<(&'static str, PathBuf)>| move |k: &str| pairs.iter().find(|(n, _)| *n == k).map(|(_, p)| p.clone().into_os_string());
        assert_eq!(known_hosts_home(&env(vec![])), None);
        assert_eq!(known_hosts_home(&env(vec![("HOME", empty.0.clone())])), None);
        assert_eq!(known_hosts_home(&env(vec![("HOME", home.0.clone())])), Some(home.0.clone()));
        // curl's own folder first, then the home folder.
        assert_eq!(known_hosts_home(&env(vec![("CURL_HOME", empty.0.clone()), ("HOME", home.0.clone())])), Some(home.0.clone()));
        assert_eq!(known_hosts_home(&env(vec![("CURL_HOME", home.0.clone()), ("HOME", empty.0.clone())])), Some(home.0.clone()));
        if cfg!(windows) {
            assert_eq!(known_hosts_home(&env(vec![("USERPROFILE", home.0.clone())])), Some(home.0.clone()));
            assert_eq!(known_hosts_home(&env(vec![("APPDATA", home.0.clone())])), Some(home.0.clone()));
        }
    }

    #[test]
    fn sftp_logs_in_only_where_the_servers_key_can_be_checked() {
        let none = |_: &str| None;
        let r = Remote { scheme: Scheme::Sftp, host: "h.example:2222".into(), path: "www/".into() };
        // No known_hosts anywhere: curl would check nothing, so nothing is sent.
        let e = ssh_home(&r, "deploy", false, false, &none).unwrap_err();
        assert!(e.contains("-p 2222 deploy@h.example"), "{e}");
        // Git for Windows' curl checks only RSA server keys: ssh is told to note that one.
        if cfg!(windows) {
            assert!(e.contains("ssh -o HostKeyAlgorithms=rsa-sha2-512,rsa-sha2-256 -p 2222 deploy@h.example"), "{e}");
        }
        // With the check switched off, and for FTP, there is no key to check.
        assert_eq!(ssh_home(&r, "deploy", true, false, &none), Ok(None));
        assert_eq!(ssh_home(&Remote { scheme: Scheme::Ftpes, ..r.clone() }, "deploy", false, false, &none), Ok(None));
        let home = TempDir::new("home").unwrap();
        std::fs::create_dir_all(home.0.join(".ssh")).unwrap();
        std::fs::write(home.0.join(".ssh").join("known_hosts"), "").unwrap();
        let h = home.0.clone();
        assert_eq!(ssh_home(&r, "", false, false, &move |k: &str| (k == "HOME").then(|| h.clone().into_os_string())), Ok(Some(home.0.clone())));
        let plain = Remote { scheme: Scheme::Sftp, host: "[::1]".into(), path: "".into() };
        assert!(ssh_home(&plain, "", false, false, &none).unwrap_err().contains(" ::1"));
        // A known_hosts that is a folder (or can't be read) is no list curl could check against.
        let odd = TempDir::new("home").unwrap();
        std::fs::create_dir_all(odd.0.join(".ssh").join("known_hosts")).unwrap();
        assert_eq!(known_hosts_home(&|k: &str| (k == "HOME").then(|| odd.0.clone().into_os_string())), None);
        // curl's message for a key type it can't check says what to do.
        let m = curl_error(79, "curl: (79) libssh2: The requested method(s) are not currently supported", &r, "deploy", false, false);
        assert!(m.text().contains("RSA"), "{}", m.text());
    }

    /// The advice to note the server's RSA key with ssh names the port unless it is 22: on
    /// another one ssh would ask another server, and .ssh/known_hosts notes it as "[host]:port".
    #[test]
    fn the_advice_about_the_servers_key_names_its_port() {
        let r = Remote { scheme: Scheme::Sftp, host: "h.example:2222".into(), path: "www/".into() };
        let method = "curl: (79) libssh2: The requested method(s) are not currently supported";
        let t = curl_error(79, method, &r, "deploy", false, false).text().to_string();
        assert!(t.contains("ssh-keygen -R \"[h.example]:2222\""), "{t}");
        assert!(t.contains("ssh -o HostKeyAlgorithms=rsa-sha2-512,rsa-sha2-256 -p 2222 deploy@h.example"), "{t}");
        let t = curl_error(60, "curl: (60) SSL peer certificate or SSH remote key was not OK", &r, "deploy", false, false).text().to_string();
        assert!(t.contains("-p 2222 deploy@h.example"), "{t}");
        if cfg!(windows) {
            assert!(t.contains("ssh -o HostKeyAlgorithms=rsa-sha2-512,rsa-sha2-256 -p 2222 deploy@h.example"), "{t}");
        }
        // Port 22 is the one ssh takes anyway.
        for host in ["h.example", "h.example:22"] {
            let t = curl_error(79, method, &Remote { host: host.into(), ..r.clone() }, "deploy", false, false).text().to_string();
            assert!(t.contains("ssh-keygen -R h.example)") && t.contains("rsa-sha2-256 deploy@h.example"), "{t}");
        }
    }

    /// Git for Windows' curl offers only finite-field Diffie-Hellman and RSA server keys, which
    /// servers with OpenSSH 10 no longer allow by default: that is said, with what helps.
    #[test]
    fn a_key_exchange_the_server_doesnt_offer_is_explained() {
        let r = Remote { scheme: Scheme::Sftp, host: "h".into(), path: "".into() };
        let err = "curl: (2) Failure establishing ssh session: -5, Unable to exchange encryption keys";
        let m = curl_error(2, err, &r, "deploy", false, false);
        assert!(matches!(m, crate::ftp::ConnErr::Other(_)), "{m:?}");
        let t = m.text();
        assert!(t.contains("KexAlgorithms +diffie-hellman-group14-sha256") && t.contains("ftpes://"), "{t}");
        // curl's own text stays.
        assert!(t.ends_with(&format!("({err})")), "{t}");
        if cfg!(windows) {
            assert!(t.contains("diffie-hellman-group14/16/18") && t.contains("diffie-hellman-group-exchange") && t.contains("RSA"), "{t}");
        }
        // Another failure to set up the session, and FTP, keep the plain message.
        let banner = curl_error(2, "curl: (2) Failure establishing ssh session: -43, Failed getting banner", &r, "deploy", false, false);
        let ftp = curl_error(2, err, &Remote { scheme: Scheme::Ftp, ..r.clone() }, "deploy", false, false);
        for m in [banner, ftp] {
            assert!(!m.text().contains("KexAlgorithms") && m.text().contains("(curl: (2)"), "{}", m.text());
        }
    }

    /// SFTP with a key: a refused login may come from the key (Git for Windows' curl uses only
    /// RSA keys in PEM format); it stays a login error, so a password can still be given.
    #[test]
    fn a_refused_login_with_a_key_points_to_the_key() {
        use crate::ftp::ConnErr::Login;
        let r = Remote { scheme: Scheme::Sftp, host: "h".into(), path: "".into() };
        let err = "curl: (67) Authentication failure";
        let m = curl_error(67, err, &r, "deploy", true, false);
        let Login(t) = &m else { panic!("{m:?}") };
        assert!(t.contains("SSH") && t.contains(err), "{t}");
        if cfg!(windows) {
            assert!(t.contains("PEM") && t.contains("Ed25519") && t.contains("ECDSA") && t.contains("ssh-keygen -p -m PEM -f"), "{t}");
        }
        // Without a key, and on FTP, it is about the user name and password.
        let plain = curl_error(67, err, &r, "deploy", false, false);
        let ftp = curl_error(67, "curl: (67) Access denied: 530", &Remote { scheme: Scheme::Ftpes, ..r.clone() }, "deploy", true, false);
        for m in [plain, ftp] {
            assert!(matches!(&m, Login(t) if !t.contains("SSH") && !t.contains("PEM")), "{m:?}");
        }
        // With a password given as well, either may be what the server refused.
        let m = curl_error(67, err, &r, "deploy", true, true);
        let Login(t) = &m else { panic!("{m:?}") };
        assert!((t.contains("password") || t.contains("Passwort")) && t.contains("SSH"), "{t}");
        assert!(!t.contains("still log in with a password") && !t.contains("weiterhin anmelden"), "{t}");
    }

    /// Git for Windows' curl reads folder names in the ANSI code page: a user folder with other
    /// letters is handed to it by its short name, or not at all (then no key would be checked).
    #[cfg(windows)]
    #[test]
    fn curl_gets_the_known_hosts_folder_in_a_form_it_can_read() {
        let base = TempDir::new("ansi").unwrap();
        let odd = base.0.join("\u{141}ukasz \u{41e}\u{43b}\u{44c}\u{433}\u{430}");
        std::fs::create_dir_all(odd.join(".ssh")).unwrap();
        std::fs::write(odd.join(".ssh").join("known_hosts"), "h ssh-rsa AAAA\n").unwrap();
        let o = odd.clone();
        let get = move |k: &str| (k == "HOME").then(|| o.clone().into_os_string());
        let r = Remote { scheme: Scheme::Sftp, host: "h".into(), path: "".into() };
        // A curl that reads Unicode names takes the folder as it is.
        assert_eq!(ssh_home(&r, "u", false, false, &get), Ok(Some(odd.clone())));
        match ssh_home(&r, "u", false, true, &get) {
            Ok(Some(p)) => {
                assert!(ansi_safe(p.as_os_str()), "{p:?}");
                assert!(p.join(".ssh").join("known_hosts").is_file(), "{p:?}");
            }
            Ok(None) => panic!("no folder"),
            Err(e) => assert!(e.contains("CURL_HOME"), "{e}"),
        }
        assert!(ansi_safe(base.0.as_os_str()));
    }

    /// The same for the key, its public half and the certificate, which curl gets as arguments:
    /// by their short names, or not at all.
    #[cfg(windows)]
    #[test]
    fn curl_gets_key_and_certificate_paths_in_a_form_it_can_read() {
        let base = TempDir::new("ansi").unwrap();
        let odd = base.0.join("\u{141}ukasz \u{41e}\u{43b}\u{44c}\u{433}\u{430}");
        std::fs::create_dir_all(&odd).unwrap();
        for (name, text) in [("id_rsa", "private"), ("id_rsa.pub", "ssh-rsa AAAA"), ("ca.pem", "certificate")] {
            std::fs::write(odd.join(name), text).unwrap();
        }
        let key = odd.join("id_rsa").to_string_lossy().into_owned();
        let ca = odd.join("ca.pem").to_string_lossy().into_owned();
        let s = ConnSettings { user: "u", password: "", key: &key, pubkey: "", cacert: &ca, insecure: false, active: false, disable_epsv: false, proxy: "", log_file: "" };
        // A curl that reads Unicode names takes the paths as they are.
        assert_eq!(proto_args(Scheme::Sftp, &s, false, None).unwrap(), vec!["--key".to_string(), key.clone(), "--pubkey".into(), format!("{key}.pub"), "--proxytunnel".into()]);
        assert_eq!(proto_args(Scheme::Ftpes, &s, false, None).unwrap(), vec!["--ssl-reqd".to_string(), "--cacert".into(), ca.clone(), "--proxytunnel".into()]);
        // Git's: names it can read for the same files, or a refusal that says why.
        for (sch, files) in [(Scheme::Sftp, vec![("--key", "private"), ("--pubkey", "ssh-rsa AAAA")]), (Scheme::Ftpes, vec![("--cacert", "certificate")])] {
            match proto_args(sch, &s, true, None) {
                Ok(a) => {
                    for (opt, text) in files {
                        let p = &a[a.iter().position(|x| x == opt).unwrap() + 1];
                        assert!(ansi_safe(std::ffi::OsStr::new(p)), "{p}");
                        assert_eq!(std::fs::read_to_string(p).unwrap(), text);
                    }
                }
                Err(e) => assert!(e.contains("Git for Windows"), "{e}"),
            }
        }
        // A file that isn't there has no short name either: refused, not handed on garbled.
        if !ansi_safe(odd.as_os_str()) {
            let missing = odd.join("id_missing").to_string_lossy().into_owned();
            let e = proto_args(Scheme::Sftp, &ConnSettings { key: &missing, ..s }, true, None).unwrap_err();
            assert!(e.contains(&missing) && (e.contains("not found") || e.contains("nicht gefunden")), "{e}");
        }
        // A plain path stays as it is.
        let plain = base.0.join("id_plain").to_string_lossy().into_owned();
        assert_eq!(proto_args(Scheme::Sftp, &ConnSettings { key: &plain, ..s }, true, None).unwrap()[1], plain);
    }

    #[test]
    fn a_helper_left_running_may_go_on_printing() {
        let sh = if cfg!(windows) { git_root().map(|r| r.join("bin").join("sh.exe")).filter(|p| p.is_file()) } else { Some(PathBuf::from("/bin/sh")) };
        let Some(sh) = sh else { return };
        let dir = TempDir::new("bg").unwrap();
        let done = dir.0.join("done");
        // (A post-ftp-push hook like "( purge-cdn; echo purged; notify-team ) &".)
        let mut c = crate::git::base_command(&sh.to_string_lossy(), None);
        c.args(["-c", "echo started; ( sleep 3; echo purged; sleep 1; echo notifying; touch \"$0\" ) &"]).arg(done.to_string_lossy().replace('\\', "/"));
        let p = exec(c, vec![], &AtomicBool::new(false), |_| {}).unwrap();
        assert_eq!(p.code, 0);
        let t0 = std::time::Instant::now();
        while !done.exists() && t0.elapsed() < std::time::Duration::from_secs(15) {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        assert!(done.exists(), "the background job died when it printed again");
    }

    #[test]
    fn a_helper_that_keeps_printing_does_not_hold_up_the_upload() {
        let sh = if cfg!(windows) { git_root().map(|r| r.join("bin").join("sh.exe")).filter(|p| p.is_file()) } else { Some(PathBuf::from("/bin/sh")) };
        let Some(sh) = sh else { return };
        let mut c = crate::git::base_command(&sh.to_string_lossy(), None);
        // (The hook ends while the job it started is printing.)
        c.args(["-c", "echo started; ( timeout 8 sh -c 'while :; do echo .; done' ) & sleep 1"]);
        let t0 = std::time::Instant::now();
        let p = exec(c, vec![], &AtomicBool::new(false), |_| {}).unwrap();
        assert!(t0.elapsed() < std::time::Duration::from_secs(6), "{:?}", t0.elapsed());
        assert_eq!(p.code, 0);
    }

    #[test]
    fn a_helper_left_running_does_not_hold_up_the_upload() {
        let sh = if cfg!(windows) { git_root().map(|r| r.join("bin").join("sh.exe")).filter(|p| p.is_file()) } else { Some(PathBuf::from("/bin/sh")) };
        let Some(sh) = sh else { return };
        // (A hook that starts something in the background, which keeps the output open.)
        let mut c = crate::git::base_command(&sh.to_string_lossy(), None);
        c.args(["-c", "echo started; sleep 20 &"]);
        let t0 = std::time::Instant::now();
        let p = exec(c, vec![], &AtomicBool::new(false), |_| {}).unwrap();
        assert!(t0.elapsed() < std::time::Duration::from_secs(10), "{:?}", t0.elapsed());
        assert_eq!((p.code, String::from_utf8_lossy(&p.out).trim()), (0, "started"));
    }

    #[test]
    fn config_values_are_quoted_for_curl() {
        assert_eq!(cfg_quote("plain"), "\"plain\"");
        assert_eq!(cfg_quote("a\"b\\c"), "\"a\\\"b\\\\c\"");
        assert_eq!(cfg_quote("tab\tnew\nline"), "\"tab\\tnew\\nline\"");
    }
}