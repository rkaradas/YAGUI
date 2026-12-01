//! A small FTP server for the tests: keeps the files in memory and writes down every command,
//! so the uploads can be checked with the real curl.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

#[derive(Default)]
pub struct State {
    /// Absolute path ("/site/a.txt") to content.
    pub files: BTreeMap<String, Vec<u8>>,
    /// Absolute folders ("/" and "/site").
    pub dirs: BTreeSet<String>,
    /// Every command received, in order (passwords as "***").
    pub commands: Vec<String>,
    /// Runs once when a file whose path ends like this starts to come (see `on_stor`).
    pub on_stor: Option<(String, Box<dyn FnMut() + Send>)>,
}

pub struct FakeFtp {
    pub port: u16,
    pub state: Arc<Mutex<State>>,
}

impl FakeFtp {
    pub fn start(user: &'static str, pass: &'static str) -> FakeFtp {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = Arc::new(Mutex::new(State::default()));
        state.lock().unwrap().dirs.insert("/".into());
        let st = state.clone();
        std::thread::spawn(move || {
            for conn in listener.incoming().flatten() {
                let st = st.clone();
                std::thread::spawn(move || {
                    let _ = session(conn, &st, user, pass);
                });
            }
        });
        FakeFtp { port, state }
    }

    pub fn url(&self, path: &str) -> String {
        format!("ftp://127.0.0.1:{}/{path}", self.port)
    }

    pub fn file(&self, path: &str) -> Option<Vec<u8>> {
        self.state.lock().unwrap().files.get(path).cloned()
    }

    pub fn text(&self, path: &str) -> Option<String> {
        self.file(path).map(|b| String::from_utf8_lossy(&b).into_owned())
    }

    /// Puts a file on the server (and its folders), as if someone else had uploaded it.
    pub fn put(&self, path: &str, data: &[u8]) {
        let mut st = self.state.lock().unwrap();
        let mut dir = String::new();
        for part in path.trim_start_matches('/').split('/').collect::<Vec<_>>().split_last().map(|x| x.1).unwrap_or(&[]) {
            dir = format!("{dir}/{part}");
            st.dirs.insert(dir.clone());
        }
        st.files.insert(path.to_string(), data.to_vec());
    }

    pub fn files(&self) -> Vec<String> {
        self.state.lock().unwrap().files.keys().cloned().collect()
    }

    pub fn commands(&self) -> Vec<String> {
        self.state.lock().unwrap().commands.clone()
    }

    pub fn forget_commands(&self) {
        self.state.lock().unwrap().commands.clear();
    }

    /// Runs `f` once, when a file whose path ends with `name` starts to come: something changes
    /// while an upload is under way.
    pub fn on_stor(&self, name: &str, f: impl FnMut() + Send + 'static) {
        self.state.lock().unwrap().on_stor = Some((name.to_string(), Box::new(f)));
    }
}

fn normalize(p: &str) -> String {
    let mut parts: Vec<&str> = vec![];
    for x in p.split('/') {
        match x {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            x => parts.push(x),
        }
    }
    format!("/{}", parts.join("/"))
}

fn resolve(cwd: &str, arg: &str) -> String {
    if arg.starts_with('/') { normalize(arg) } else { normalize(&format!("{cwd}/{arg}")) }
}

fn parent(p: &str) -> String {
    match p.rfind('/') {
        Some(0) | None => "/".into(),
        Some(i) => p[..i].to_string(),
    }
}

fn session(conn: TcpStream, st: &Arc<Mutex<State>>, user: &str, pass: &str) -> std::io::Result<()> {
    let mut out = conn.try_clone()?;
    let mut rd = BufReader::new(conn);
    let reply = |out: &mut TcpStream, s: &str| out.write_all(format!("{s}\r\n").as_bytes());
    reply(&mut out, "220 fake ftp ready")?;
    let mut cwd = "/".to_string();
    let mut given_user = String::new();
    let mut logged_in = false;
    let mut data: Option<TcpListener> = None;
    let mut line = Vec::new();
    loop {
        line.clear();
        if rd.read_until(b'\n', &mut line)? == 0 {
            return Ok(());
        }
        let text = String::from_utf8_lossy(&line).trim_end_matches(['\r', '\n']).to_string();
        let (cmd, arg) = match text.split_once(' ') {
            Some((c, a)) => (c.to_ascii_uppercase(), a.to_string()),
            None => (text.to_ascii_uppercase(), String::new()),
        };
        st.lock().unwrap().commands.push(if cmd == "PASS" { "PASS ***".into() } else { text.clone() });
        if !logged_in && !matches!(cmd.as_str(), "USER" | "PASS" | "QUIT" | "AUTH" | "FEAT" | "SYST") {
            reply(&mut out, "530 not logged in")?;
            continue;
        }
        let answer: String = match cmd.as_str() {
            "USER" => {
                given_user = arg;
                "331 password please".into()
            }
            "PASS" => {
                if given_user == user && arg == pass {
                    logged_in = true;
                    "230 logged in".into()
                } else {
                    "530 login incorrect".into()
                }
            }
            "PWD" => format!("257 \"{cwd}\" is the current directory"),
            "CWD" => {
                let p = resolve(&cwd, &arg);
                if st.lock().unwrap().dirs.contains(&p) {
                    cwd = p;
                    "250 ok".into()
                } else {
                    "550 no such directory".into()
                }
            }
            "CDUP" => {
                cwd = parent(&cwd);
                "250 ok".into()
            }
            "MKD" => {
                let p = resolve(&cwd, &arg);
                let mut s = st.lock().unwrap();
                if s.dirs.contains(&parent(&p)) && !s.dirs.contains(&p) && !s.files.contains_key(&p) {
                    s.dirs.insert(p.clone());
                    format!("257 \"{p}\" created")
                } else {
                    "550 cannot create".into()
                }
            }
            "RMD" => {
                let p = resolve(&cwd, &arg);
                let mut s = st.lock().unwrap();
                let inside = format!("{p}/");
                let empty = !s.files.keys().any(|f| f.starts_with(&inside)) && !s.dirs.iter().any(|d| d.starts_with(&inside));
                if p != "/" && s.dirs.contains(&p) && empty {
                    s.dirs.remove(&p);
                    "250 removed".into()
                } else {
                    "550 cannot remove".into()
                }
            }
            "TYPE" => "200 type set".into(),
            "SYST" => "215 UNIX Type: L8".into(),
            "FEAT" => "211 no features".into(),
            "OPTS" | "NOOP" => "200 ok".into(),
            "EPSV" | "PASV" => {
                let l = TcpListener::bind("127.0.0.1:0")?;
                let port = l.local_addr()?.port();
                data = Some(l);
                if cmd == "EPSV" { format!("229 Entering Extended Passive Mode (|||{port}|)") } else { format!("227 Entering Passive Mode (127,0,0,1,{},{})", port / 256, port % 256) }
            }
            "SIZE" => match st.lock().unwrap().files.get(&resolve(&cwd, &arg)) {
                Some(f) => format!("213 {}", f.len()),
                None => "550 no such file".into(),
            },
            "STOR" => {
                let p = resolve(&cwd, &arg);
                let hook = {
                    let mut s = st.lock().unwrap();
                    match &s.on_stor {
                        Some((name, _)) if p.ends_with(name.as_str()) => s.on_stor.take(),
                        _ => None,
                    }
                };
                if let Some((_, mut f)) = hook {
                    f();
                }
                if !st.lock().unwrap().dirs.contains(&parent(&p)) {
                    "553 no such directory".into()
                } else if let Some(l) = data.take() {
                    reply(&mut out, "150 ok to send")?;
                    let (mut d, _) = l.accept()?;
                    let mut buf = vec![];
                    d.read_to_end(&mut buf)?;
                    st.lock().unwrap().files.insert(p, buf);
                    "226 transfer complete".into()
                } else {
                    "425 use EPSV or PASV first".into()
                }
            }
            "RETR" => {
                let p = resolve(&cwd, &arg);
                let content = st.lock().unwrap().files.get(&p).cloned();
                match (content, data.take()) {
                    (Some(c), Some(l)) => {
                        reply(&mut out, "150 sending")?;
                        let (mut d, _) = l.accept()?;
                        d.write_all(&c)?;
                        drop(d);
                        "226 transfer complete".into()
                    }
                    (None, _) => "550 no such file".into(),
                    (Some(_), None) => "425 use EPSV or PASV first".into(),
                }
            }
            "DELE" => {
                let p = resolve(&cwd, &arg);
                if st.lock().unwrap().files.remove(&p).is_some() { "250 deleted".into() } else { "550 no such file".into() }
            }
            "NLST" | "LIST" => match data.take() {
                Some(l) => {
                    reply(&mut out, "150 listing")?;
                    let (mut d, _) = l.accept()?;
                    let prefix = if cwd == "/" { "/".to_string() } else { format!("{cwd}/") };
                    let names: Vec<String> = {
                        let s = st.lock().unwrap();
                        s.files.keys().chain(s.dirs.iter()).filter_map(|f| f.strip_prefix(&prefix)).filter(|n| !n.is_empty() && !n.contains('/')).map(String::from).collect()
                    };
                    for n in names {
                        d.write_all(format!("{n}\r\n").as_bytes())?;
                    }
                    drop(d);
                    "226 listing done".into()
                }
                None => "425 use EPSV or PASV first".into(),
            },
            "QUIT" => {
                reply(&mut out, "221 bye")?;
                return Ok(());
            }
            "ABOR" => "226 aborted".into(),
            _ => "502 not implemented".into(),
        };
        reply(&mut out, &answer)?;
    }
}
