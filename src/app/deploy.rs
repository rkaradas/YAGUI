//! The Git FTP dialog: what is on the server and what an upload would change there; then upload
//! the changes, all files, or only note the commit. And the targets' settings (git-ftp's
//! scopes), stored as `git-ftp.*` in the repository's config.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use eframe::egui::{self, Align, Align2, Color32, FontId, Id, Layout, RichText, Vec2};

use super::ui::{icon, icon_button};
use super::{App, Bg, View};
use crate::ftp::{self, Action, Check, ConnErr, Settings, Source, Target};
use crate::git::{Job, JobState};
use crate::i18n::{tr, trs};
use crate::icons::Icon;
use crate::theme;

/// The settings form.
struct Edit {
    t: Target,
    new: bool,
    /// Keep the password in the repository's config; else only while YAGUI runs.
    save_password: bool,
    more: bool,
    /// Asking whether to delete the target.
    delete: bool,
}

/// Settings being saved, or a target being deleted, as a job.
struct Saving {
    job: u64,
    /// The target shown afterwards.
    scope: String,
    /// Saving: the password kept for the target while YAGUI runs (from when it is saved), and
    /// what was saved.
    saved: Option<(String, Target)>,
}

pub struct FtpState {
    repo: PathBuf,
    settings: Settings,
    scopes: Vec<String>,
    sel: String,
    target: Target,
    edit: Option<Edit>,
    /// The password typed for the selected target.
    password: String,
    check: Bg<Check>,
    result: Option<Check>,
    /// The last upload started from here (also one started before the dialog was reopened),
    /// and its target; when it ends, the server is checked again.
    job: Option<u64>,
    job_scope: String,
    job_seen_end: bool,
    /// Saving or deleting settings, then the target to show.
    save_job: Option<Saving>,
    /// The job whose state the dialog shows (the one started last).
    shown_job: Option<u64>,
    dry_run: bool,
    /// Asking before an upload that needs a second thought.
    confirm: Option<Action>,
    show_files: bool,
    /// The target the shown result was checked with.
    checked: Option<Target>,
    /// Shown above the overview (the settings changed, …).
    notice: Option<String>,
}

fn pw_key(repo: &Path, scope: &str) -> String {
    format!("{}\n{scope}", repo.display())
}

fn scope_label(s: &str) -> String {
    if s.is_empty() { tr("Default", "Standard").to_string() } else { s.to_string() }
}

impl FtpState {
    fn load(repo: PathBuf, sel: Option<&str>, pw: &HashMap<String, String>) -> FtpState {
        let settings = Settings::read(&repo);
        let scopes = settings.scopes();
        let sel = sel.filter(|s| scopes.iter().any(|x| x == s)).map(String::from).or_else(|| scopes.first().cloned()).unwrap_or_default();
        let target = settings.target(&sel);
        let password = pw.get(&pw_key(&repo, &sel)).cloned().unwrap_or_default();
        FtpState {
            repo,
            settings,
            scopes,
            sel,
            target,
            edit: None,
            password,
            check: Bg::default(),
            result: None,
            job: None,
            job_scope: String::new(),
            job_seen_end: true,
            save_job: None,
            shown_job: None,
            dry_run: false,
            confirm: None,
            show_files: false,
            checked: None,
            notice: None,
        }
    }

    /// FTP with a user name needs a password, unless one is stored or comes from elsewhere;
    /// SFTP may log in with a key, so it is only asked for when the server wants one.
    fn needs_password(&self) -> bool {
        let t = &self.target;
        let Ok((remote, login)) = ftp::remote::parse_url(&t.url, "") else { return false };
        let user = if t.user.trim().is_empty() { login.user.unwrap_or_default() } else { t.user.trim().to_string() };
        remote.scheme != ftp::remote::Scheme::Sftp
            && !user.is_empty()
            && !user.eq_ignore_ascii_case("anonymous")
            && self.password.is_empty()
            && t.password.is_empty()
            && login.password.is_none()
            && t.keychain.trim().is_empty()
            && t.password_command.trim().is_empty()
    }

    /// Settings from `.git-ftp-config` that decide where the login goes.
    fn from_file(&self) -> Vec<&'static str> {
        self.settings.from_file(&self.sel)
    }

    /// Connect right away when the dialog opens: not when a password is missing, and not when
    /// the repository's own `.git-ftp-config` says where the login goes (a pulled change could
    /// otherwise send the stored password elsewhere without a click).
    fn auto_connect(&self) -> bool {
        !self.needs_password() && self.from_file().is_empty()
    }

    fn start_check(&mut self) {
        let (repo, t, pw) = (self.repo.clone(), self.target.clone(), self.password.clone());
        self.result = None;
        self.confirm = None;
        self.notice = None;
        self.checked = Some(t.clone());
        self.check.start(move || {
            let cancel = crate::git::thread_cancel().unwrap_or_else(|| Arc::new(AtomicBool::new(false)));
            ftp::check(&repo, &t, &pw, &cancel)
        });
    }

    /// Reads the settings again and shows this target (what runs goes on); connects when it may.
    fn select(&mut self, scope: &str, pw: &HashMap<String, String>) {
        self.reload_as(scope, pw);
        if self.result.is_none() && !self.check.busy() && self.auto_connect() {
            self.start_check();
        }
    }

    /// Reads the settings again: they may have changed meanwhile, here or through a pulled
    /// `.git-ftp-config`. True if the target changed; what was found about the server is gone
    /// then.
    fn reload(&mut self, pw: &HashMap<String, String>) -> bool {
        let sel = self.sel.clone();
        self.reload_as(&sel, pw)
    }

    fn reload_as(&mut self, scope: &str, pw: &HashMap<String, String>) -> bool {
        let mut st = FtpState::load(self.repo.clone(), Some(scope), pw);
        // What runs goes on.
        st.job = self.job;
        st.job_scope = std::mem::take(&mut self.job_scope);
        st.job_seen_end = self.job_seen_end;
        st.save_job = self.save_job.take();
        st.shown_job = self.shown_job;
        st.dry_run = self.dry_run;
        if st.sel == self.sel {
            st.notice = self.notice.take();
            if !self.password.is_empty() {
                st.password = std::mem::take(&mut self.password);
            }
        }
        let changed = st.sel != self.sel || st.target != self.target;
        if !changed {
            st.result = self.result.take();
            st.checked = self.checked.take();
            st.check = std::mem::take(&mut self.check);
            st.confirm = self.confirm;
            st.show_files = self.show_files;
            st.edit = self.edit.take();
        }
        *self = st;
        changed
    }

    /// Checks the server with the settings as they are now. When they changed and
    /// `.git-ftp-config` decides where the login goes, they are shown first instead: connecting
    /// takes another click then.
    fn recheck(&mut self, pw: &HashMap<String, String>) {
        if self.reload(pw) && !self.from_file().is_empty() {
            self.notice = Some(tr("The settings changed: check them before connecting.", "Die Einstellungen haben sich geändert: prüfe sie, bevor du verbindest.").into());
            return;
        }
        self.start_check();
    }

    /// The settings form: of the selected target, or of a new one (which starts with what it
    /// would take over from the default target).
    fn open_settings(&mut self, new: bool) {
        let mut t = if new { self.settings.target("") } else { self.target.clone() };
        if new {
            t.scope = String::new();
        }
        let stored = !t.password.is_empty();
        // A password typed in this session is the one in use: the form shows that one.
        if !new && !self.password.is_empty() {
            t.password = self.password.clone();
        }
        let more = !t.remote_root.is_empty() || !t.key.is_empty() || !t.cacert.is_empty() || t.insecure || t.active || t.disable_epsv || !t.proxy.is_empty() || !t.branch.is_empty() || t.log_file != ftp::LOG_FILE;
        self.edit = Some(Edit { t, new, save_password: stored, more, delete: false });
        self.confirm = None;
    }

    /// After saving a target's settings: the password in use for it is the one given there (or
    /// none), not one typed at the prompt before.
    fn after_save(&mut self, scope: &str, typed: &str) {
        if scope == self.sel {
            self.password = typed.to_string();
        }
    }

    /// After deleting the target: its password is forgotten.
    fn after_remove(&mut self) {
        self.password.clear();
    }

    /// Whether the server is checked on its own after an upload. When `.git-ftp-config` says
    /// where the login goes, only with the settings someone clicked Connect with.
    fn may_check_after_upload(&self) -> bool {
        self.sel == self.job_scope && !self.needs_password() && (self.from_file().is_empty() || self.checked.as_ref() == Some(&self.target))
    }

    /// Saved: the form closes, and the target shows as it reads now.
    fn saved(&mut self, scope: &str, pw: &HashMap<String, String>) {
        self.edit = None;
        self.select(scope, pw);
    }

    /// The password kept for a target while YAGUI runs, or none.
    fn use_password(&mut self, scope: &str, session: &str, pw: &mut HashMap<String, String>) {
        self.after_save(scope, session);
        let key = pw_key(&self.repo, scope);
        if session.is_empty() {
            pw.remove(&key);
        } else {
            pw.insert(key, session.to_string());
        }
    }

    /// Saving (or deleting) ended. Done: the password given there counts from now on, the form
    /// closes and the target shows as saved. Failed (part may be written): the settings are read
    /// again, the form stays, and nothing connects on its own.
    fn save_ended(&mut self, ok: bool, scope: &str, session: Option<&str>, pw: &mut HashMap<String, String>) {
        if ok {
            if let Some(s) = session {
                self.use_password(scope, s, pw);
            }
            self.saved(scope, pw);
            if self.scopes.is_empty() {
                self.open_settings(true);
            }
        } else {
            let form = self.edit.take();
            self.reload(pw);
            self.edit = form;
        }
    }

    /// Opens the settings form (of a new target, or the selected one) with the settings as they
    /// are now; not while settings are being saved (the form that was saved closes then).
    fn wish_edit(&mut self, new: bool, pw: &HashMap<String, String>) {
        if self.save_job.is_some() {
            return;
        }
        self.reload(pw);
        self.open_settings(new);
    }

    /// Screenshots: the file list open.
    pub(super) fn expand_files(&mut self) {
        self.show_files = true;
    }

    /// Screenshots wait for the server's answer.
    pub(super) fn checking(&self) -> bool {
        self.check.busy()
    }
}

fn primary(ui: &mut egui::Ui, label: &str, enabled: bool) -> bool {
    ui.add_enabled(enabled, egui::Button::new(RichText::new(label).color(Color32::WHITE)).fill(if enabled { theme::ACCENT_DARK() } else { theme::dk(0x36, 0x36, 0x39) }).min_size(Vec2::new(96.0, 26.0))).clicked()
}

fn rule(ui: &mut egui::Ui) {
    ui.add_space(8.0);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 1.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, 0, theme::LINE());
    ui.add_space(8.0);
}

fn dim(s: &str) -> RichText {
    RichText::new(s).color(theme::TEXT_DIM())
}

fn warning(ui: &mut egui::Ui, text: &str) {
    ui.horizontal_wrapped(|ui| {
        icon(ui, Icon::Warning, 14.0, theme::ORANGE());
        ui.label(RichText::new(text).color(theme::ORANGE()));
    });
}

/// The last lines of a text (a job's output can be long; only its end is shown).
fn tail(s: &str, lines: usize) -> &str {
    let t = s.trim_end();
    match t.rmatch_indices('\n').nth(lines.saturating_sub(1)) {
        Some((i, _)) => &t[i + 1..],
        None => t,
    }
}

/// The state of a job started here, with the end of its output.
fn job_status(ui: &mut egui::Ui, jobs: &[Job], id: Option<u64>) {
    let Some(j) = id.and_then(|id| jobs.iter().find(|j| j.id == id)) else { return };
    ui.add_space(6.0);
    let (txt, col) = match j.state() {
        JobState::Running => (tr("Running…", "Läuft…").to_string(), theme::ACCENT()),
        JobState::Done(0) | JobState::Started => (tr("Done", "Fertig").to_string(), theme::GREEN()),
        JobState::Done(_) => (tr("Failed", "Fehlgeschlagen").to_string(), theme::RED()),
    };
    ui.horizontal(|ui| {
        if j.state() == JobState::Running {
            ui.spinner();
        }
        ui.label(RichText::new(txt).size(12.0).color(col));
        ui.add(egui::Label::new(RichText::new(&j.title).size(12.0).color(theme::TEXT_FAINT())).truncate());
    });
    let out = j.output();
    let last = tail(&out, 40);
    if !last.trim().is_empty() {
        egui::Frame::new().fill(theme::dk(0x1c, 0x1c, 0x1c)).corner_radius(4).inner_margin(6).show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::ScrollArea::vertical().id_salt(("ftpout", j.id)).max_height(120.0).stick_to_bottom(true).show(ui, |ui| {
                ui.add(egui::Label::new(RichText::new(last).monospace().size(11.5)).wrap());
            });
        });
    }
}

/// The `git config` calls as shown: a password (also one in an address) as dots.
fn shown_config(args: &[String]) -> String {
    let secret = args.iter().any(|a| a.ends_with(".password")) && !args.iter().any(|a| a == "--unset-all");
    let n = args.len();
    // (An empty one, which stops a password being taken over, shows as such.)
    let parts: Vec<String> = args.iter().enumerate().map(|(i, a)| if secret && i == n - 1 && !a.is_empty() { "••••".to_string() } else { crate::catalog::quote_for_display(&ftp::remote::mask_url(a)) }).collect();
    format!("git {}", parts.join(" "))
}

/// The values from `.git-ftp-config` that decide where the login goes, as shown before
/// connecting (passwords as dots): a pulled change to the file could send the login elsewhere,
/// and only the address shows on its own.
fn from_file_lines(t: &Target, keys: &[&str]) -> Vec<(&'static str, String)> {
    let mask = ftp::remote::mask_url;
    let or_none = |v: &str| if v.trim().is_empty() { tr("none", "keine").to_string() } else { v.to_string() };
    keys.iter()
        .filter_map(|k| {
            Some(match *k {
                "url" => (tr("Address", "Adresse"), mask(&t.url)),
                "user" => (tr("User", "Benutzer"), or_none(&t.user)),
                "remote-root" => (tr("Folder on the server", "Ordner auf dem Server"), or_none(&t.remote_root)),
                "proxy" if t.proxy.trim().is_empty() && !t.http_proxy.is_empty() => ("Proxy", trs(format!("Git's http.proxy {}", mask(&t.http_proxy)), format!("Gits http.proxy {}", mask(&t.http_proxy)))),
                "proxy" => ("Proxy", if t.proxy.trim().is_empty() { tr("none", "keiner").to_string() } else { mask(&t.proxy) }),
                "insecure" => (tr("Check of certificate and SSH key", "Prüfung von Zertifikat und SSH-Schlüssel"), if t.insecure { tr("off", "aus") } else { tr("on", "an") }.to_string()),
                "cacert" => (tr("Certificate file", "Zertifikatsdatei"), or_none(&t.cacert)),
                "key" => (tr("SSH key", "SSH-Schlüssel"), or_none(&t.key)),
                "pubkey" => (tr("Public SSH key", "Öffentlicher SSH-Schlüssel"), or_none(&t.pubkey)),
                "deployedsha1file" => (tr("Log file on the server", "Log-Datei auf dem Server"), t.log_file.clone()),
                _ => return None,
            })
        })
        .collect()
}

/// Before connecting: the values `.git-ftp-config` sets for where the login goes. False if it
/// sets none.
fn from_file_warning(ui: &mut egui::Ui, st: &FtpState) -> bool {
    let keys = st.from_file();
    if keys.is_empty() {
        return false;
    }
    warning(ui, tr(
        "These come from .git-ftp-config in the repository and decide where the login goes. Check them before connecting: a pulled change could send your password elsewhere.",
        "Diese Werte kommen aus .git-ftp-config im Repository und bestimmen, wohin die Anmeldung geht. Prüfe sie, bevor du verbindest: eine geholte Änderung könnte dein Passwort woandershin schicken.",
    ));
    egui::Grid::new("ftp_from_file").num_columns(2).spacing([12.0, 2.0]).show(ui, |ui| {
        for (label, value) in from_file_lines(&st.target, &keys) {
            ui.label(dim(label));
            let off = label == tr("Check of certificate and SSH key", "Prüfung von Zertifikat und SSH-Schlüssel") && st.target.insecure;
            ui.add(egui::Label::new(RichText::new(value).monospace().size(12.0).color(if off { theme::ORANGE() } else { theme::TEXT_STRONG() })).truncate());
            ui.end_row();
        }
    });
    ui.add_space(6.0);
    true
}

/// What may be started now: (an upload, marking as uploaded). Marking sends no files, so files
/// that can't be sent don't stop it; a plan that failed does.
fn allowed(c: &Check, running: bool) -> (bool, bool) {
    let base = c.problems.is_empty() && !running && !c.local.is_empty() && !matches!(c.plan, Some(Err(_)));
    let blocked = matches!(&c.plan, Some(Ok(p)) if !p.blocked.is_empty());
    (base && !blocked, base)
}

/// The password kept for a target while YAGUI runs once its settings are saved: the one typed
/// when it isn't stored; none when the settings give it (stored, taken over from the default
/// target, or from .git-ftp-config), so that a later change there applies.
fn session_password(store: bool, from_file: bool, typed: &str) -> String {
    if store || from_file { String::new() } else { typed.to_string() }
}

/// What the dialog asks the app to do.
#[derive(Default)]
struct Wish {
    run: Option<Action>,
    connect: bool,
    stop_check: bool,
    jump: Option<String>,
    /// Open the settings: of a new target (true) or of the selected one.
    edit: Option<bool>,
    cancel_edit: bool,
    select: Option<String>,
}

impl App {
    pub(super) fn open_ftp(&mut self, setup: bool) {
        let Some(r) = self.tabs.get(self.active) else {
            let now = super::REPAINT.get().map(|c| c.input(|i| i.time)).unwrap_or(0.0);
            self.toast = Some((tr("Open a repository first.", "Öffne zuerst ein Repository.").into(), now));
            return;
        };
        let repo = r.path.clone();
        // Already open for this repository: it stays (an upload may be running), with the
        // settings as they are now.
        if let Some(st) = self.ftp.as_mut().filter(|s| s.repo == repo) {
            if st.edit.is_none() && st.save_job.is_none() {
                if st.reload(&self.ftp_pw) && st.auto_connect() {
                    st.start_check();
                }
                if setup {
                    st.open_settings(st.scopes.is_empty());
                }
            }
            return;
        }
        let mut st = FtpState::load(repo.clone(), None, &self.ftp_pw);
        // An upload that was started before the dialog was closed and still runs.
        if let Some((id, scope)) = self.ftp_jobs.get(&repo).cloned() {
            if self.jobs.iter().any(|j| j.id == id && j.state() == JobState::Running) {
                st.job = Some(id);
                st.job_scope = scope;
                st.shown_job = Some(id);
                st.job_seen_end = false;
            }
        }
        if setup || st.scopes.is_empty() {
            let new = st.scopes.is_empty();
            st.open_settings(new);
        } else if st.auto_connect() {
            st.start_check();
        }
        self.ftp = Some(st);
    }

    pub(super) fn ftp_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut st) = self.ftp.take() else { return };
        if let Some(c) = st.check.take() {
            st.result = Some(c);
        }
        let ended = |id: u64| self.jobs.iter().find(|j| j.id == id).map(|j| j.state() != JobState::Running).unwrap_or(true);
        // An upload ended: the server has another commit now (only for the target it went to).
        if let Some(id) = st.job {
            if !st.job_seen_end && ended(id) {
                st.job_seen_end = true;
                if st.edit.is_none() {
                    st.reload(&self.ftp_pw);
                }
                if st.may_check_after_upload() {
                    st.start_check();
                }
            }
        }
        // Settings saved or removed: read them again (also after a failure: part may be written).
        if let Some(id) = st.save_job.as_ref().map(|j| j.job) {
            if ended(id) {
                let ok = self.jobs.iter().find(|j| j.id == id).is_some_and(|j| j.state() == JobState::Done(0));
                if let Some(saving) = st.save_job.take() {
                    st.save_ended(ok, &saving.scope, saving.saved.as_ref().map(|(p, _)| p.as_str()), &mut self.ftp_pw);
                    // A value this repository's config can't change (it comes from a file Git reads
                    // after it): said, not passed over.
                    let off = saving.saved.as_ref().filter(|_| ok).map(|(_, t)| st.settings.differences(t)).unwrap_or_default();
                    if !off.is_empty() {
                        st.notice = Some(trs(
                            format!("Saved, but these settings still have other values: {}. They come from a file Git reads after this repository's config (include.path) or from config.worktree: change them there.", off.join(", ")),
                            format!("Gespeichert, aber diese Einstellungen haben weiter andere Werte: {}. Sie kommen aus einer Datei, die Git nach der Konfiguration dieses Repositorys liest (include.path), oder aus config.worktree: ändere sie dort.", off.join(", ")),
                        ));
                    }
                }
            }
        }
        let running = st.job.is_some_and(|id| !ended(id)) || st.save_job.is_some();
        let mut open = true;
        let mut wish = Wish::default();
        let mut save: Option<(Target, String, bool)> = None;
        // (While settings are saved, no other form opens: the saved one closes when it ends.)
        let saving = st.save_job.is_some();
        let mut remove = false;
        let title = format!("Git FTP — {}", self.tab_name(&st.repo));
        let max_h = (ctx.content_rect().height() - 330.0).max(220.0);
        let jobs = &self.jobs;
        egui::Window::new(RichText::new(title).font(FontId::new(14.0, theme::semibold())))
            .id(Id::unique("ftp_dialog"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .pivot(Align2::CENTER_CENTER)
            .default_pos(ctx.content_rect().center())
            .frame(egui::Frame::window(&ctx.global_style()).inner_margin(egui::Margin::same(18)))
            .show(ctx, |ui| {
                ui.set_width(640.0);
                ui.label(RichText::new(tr(
                    "Uploads to an FTP or SFTP server only what changed since the last upload. The server keeps the uploaded commit in .git-ftp.log, as git-ftp does (which need not be installed).",
                    "Lädt auf einen FTP- oder SFTP-Server nur hoch, was sich seit dem letzten Upload geändert hat. Der Server merkt sich den hochgeladenen Commit in .git-ftp.log, wie bei git-ftp (das nicht installiert sein muss).",
                )).size(12.5).color(theme::TEXT_DIM()));
                ui.add_space(10.0);
                let editing = st.edit.is_some();
                ui.horizontal(|ui| {
                    ui.label(dim(tr("Target", "Ziel")));
                    if st.edit.as_ref().is_some_and(|e| e.new) {
                        ui.label(RichText::new(tr("new", "neu")).italics());
                    } else if !st.scopes.is_empty() {
                        ui.add_enabled_ui(!editing, |ui| {
                            egui::ComboBox::from_id_salt("ftp_scope").width(200.0).selected_text(scope_label(&st.sel)).show_ui(ui, |ui| {
                                for s in &st.scopes {
                                    if ui.selectable_label(*s == st.sel, scope_label(s)).clicked() && *s != st.sel {
                                        wish.select = Some(s.clone());
                                    }
                                }
                            });
                        });
                    }
                    if !editing {
                        if ui.add_enabled(!saving, egui::Button::new(tr("Settings…", "Einstellungen…"))).clicked() {
                            wish.edit = Some(false);
                        }
                        if ui.add_enabled(!saving, egui::Button::new(tr("New Target…", "Neues Ziel…"))).on_hover_text(tr("Another server or folder, e.g. test and live", "Ein weiterer Server oder Ordner, z. B. Test und Live")).clicked() {
                            wish.edit = Some(true);
                        }
                    }
                });
                if !editing {
                    let addr = st.result.as_ref().map(|c| c.address.clone()).unwrap_or_else(|| ftp::remote::mask_url(&st.target.url));
                    ui.add(egui::Label::new(RichText::new(addr).monospace().size(12.0).color(theme::TEXT_STRONG())).truncate());
                }
                rule(ui);
                if let Some(e) = st.edit.as_mut() {
                    settings_form(ui, e, &st.settings, &st.scopes, &mut save, &mut remove, &mut wish, running, saving, max_h);
                } else if let Some(c) = st.result.take() {
                    // (Taken out while drawn: a big plan is not copied every frame.)
                    overview(ui, &mut st, Some(&c), running, &mut wish);
                    st.result = Some(c);
                } else {
                    overview(ui, &mut st, None, running, &mut wish);
                }
                job_status(ui, jobs, st.shown_job);
            });

        // ---------------------------------------------------------------- what was asked for
        if let Some(s) = wish.select {
            st.select(&s, &self.ftp_pw);
        }
        if wish.cancel_edit {
            st.edit = None;
            if st.scopes.is_empty() {
                // No target to go back to.
                open = false;
            } else if st.result.is_none() && !st.check.busy() && st.auto_connect() {
                st.start_check();
            }
        }
        if let Some(new) = wish.edit {
            st.wish_edit(new, &self.ftp_pw);
        }
        if wish.stop_check {
            st.check.stop();
        }
        if wish.connect {
            if !st.password.is_empty() {
                self.ftp_pw.insert(pw_key(&st.repo, &st.sel), st.password.clone());
            }
            st.recheck(&self.ftp_pw);
        }
        if let Some(sha) = wish.jump {
            if let Some(i) = self.tabs.iter().position(|t| t.path == st.repo) {
                self.commands_view = false;
                self.manager_active = false;
                self.active = i;
                let t = &mut self.tabs[i];
                t.view = View::Commits;
                t.jump(sha);
            }
        }
        // The upload goes with the settings the server was checked with; changed since (here, or
        // through a pulled .git-ftp-config), it is checked again first.
        let run = wish.run.filter(|_| {
            let same = st.checked.as_ref() == Some(&Settings::read(&st.repo).target(&st.sel));
            if !same {
                st.recheck(&self.ftp_pw);
                st.notice = Some(tr("The settings changed since the check: nothing was uploaded. Look at the server's state again, then upload.", "Die Einstellungen haben sich seit der Prüfung geändert: es wurde nichts hochgeladen. Sieh dir den Stand auf dem Server noch einmal an und lade dann hoch.").into());
            }
            same
        });
        if let Some(action) = run {
            st.notice = None;
            let expect = st.result.as_ref().and_then(|c| c.server.clone().ok());
            let local = st.result.as_ref().map(|c| c.local.clone()).filter(|l| !l.is_empty());
            let opts = ftp::RunOpts { dry_run: st.dry_run, expect, local, ..Default::default() };
            let (repo, t, pw) = (st.repo.clone(), st.target.clone(), st.password.clone());
            let verb = match action {
                Action::Push => tr("Upload changes", "Änderungen hochladen"),
                Action::All => tr("Upload all files", "Alle Dateien hochladen"),
                Action::Init => tr("First upload", "Erster Upload"),
                Action::Catchup => tr("Mark as uploaded", "Als hochgeladen markieren"),
            };
            let dry = if st.dry_run { tr(" (dry run)", " (Probelauf)") } else { "" };
            let address = st.result.as_ref().map(|c| c.address.clone()).unwrap_or_else(|| ftp::remote::mask_url(&t.url));
            let title = format!("Git FTP: {verb}{dry}");
            let display = format!("{verb}{dry} → {address}");
            let id = self.spawn_task(title, display, ctx, move |log, cancel| match ftp::run(&repo, &t, &pw, action, &opts, log, cancel) {
                Ok(m) => {
                    log(&m);
                    0
                }
                Err(e) => {
                    log(&e);
                    1
                }
            });
            self.ftp_jobs.insert(st.repo.clone(), (id, st.sel.clone()));
            st.job = Some(id);
            st.job_scope = st.sel.clone();
            st.shown_job = Some(id);
            st.job_seen_end = false;
            st.confirm = None;
        }
        if let Some((new, session, is_new)) = save {
            let calls = st.settings.save_args(&new, is_new);
            if calls.is_empty() {
                st.use_password(&new.scope, &session, &mut self.ftp_pw);
                st.saved(&new.scope, &self.ftp_pw);
            } else {
                // (The password counts once the settings are saved: if that fails, the old ones
                // and the old password stay together.)
                let id = self.config_task(tr("Git FTP: save settings", "Git FTP: Einstellungen speichern"), calls, &st.repo, ctx);
                st.save_job = Some(Saving { job: id, scope: new.scope.clone(), saved: Some((session, new)) });
                st.shown_job = Some(id);
            }
        }
        if remove {
            let scope = st.sel.clone();
            self.ftp_pw.remove(&pw_key(&st.repo, &scope));
            st.after_remove();
            let calls = st.settings.remove_args(&scope);
            st.edit = None;
            if calls.is_empty() {
                st.select("", &self.ftp_pw);
            } else {
                let id = self.config_task(tr("Git FTP: delete target", "Git FTP: Ziel löschen"), calls, &st.repo, ctx);
                st.save_job = Some(Saving { job: id, scope: String::new(), saved: None });
                st.shown_job = Some(id);
            }
        }
        if open && !ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.ftp = Some(st);
        }
    }

    /// Runs `git config` calls in `dir` one after the other as one job, up to the first that
    /// fails; a key that isn't there is no error when removing it.
    pub(super) fn config_task(&mut self, title: &str, calls: Vec<Vec<String>>, dir: &Path, ctx: &egui::Context) -> u64 {
        let shown: Vec<String> = calls.iter().map(|a| shown_config(a)).collect();
        let dir = dir.to_path_buf();
        self.spawn_task(title.to_string(), shown.join("\n"), ctx, move |log, _| {
            for (a, s) in calls.iter().zip(&shown) {
                log(&format!("> {s}"));
                let o = crate::git::run_owned(Some(&dir), a, None);
                let missing = o.code == 5 && a.iter().any(|x| x == "--unset-all");
                if !o.ok() && !missing {
                    log(o.stderr.trim());
                    return 1;
                }
            }
            0
        })
    }
}

/// What is on the server, what an upload would do, and the buttons for it.
fn overview(ui: &mut egui::Ui, st: &mut FtpState, c: Option<&Check>, running: bool, wish: &mut Wish) {
    if let Some(n) = &st.notice {
        warning(ui, n);
        ui.add_space(4.0);
    }
    let login_failed = c.is_some_and(|c| matches!(c.server, Err(ConnErr::Login(_))));
    if (st.needs_password() && c.is_none() && !st.check.busy()) || login_failed {
        if let Some(Err(ConnErr::Login(m))) = c.map(|c| &c.server) {
            ui.label(RichText::new(m).color(theme::RED()));
            ui.add_space(4.0);
        }
        // The password goes where these say.
        from_file_warning(ui, st);
        ui.horizontal(|ui| {
            ui.label(dim(tr("Password", "Passwort")));
            let r = ui.add(egui::TextEdit::singleline(&mut st.password).password(true).desired_width(260.0));
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if primary(ui, tr("Connect", "Verbinden"), !st.password.is_empty()) || (enter && !st.password.is_empty()) {
                wish.connect = true;
            }
        });
        ui.label(RichText::new(tr("Kept only while YAGUI runs. To store it, use Settings.", "Wird nur behalten, solange YAGUI läuft. Speichern lässt es sich unter Einstellungen.")).size(11.5).color(theme::TEXT_FAINT()));
        return;
    }
    if st.check.busy() {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(dim(&trs(format!("Reading {} on the server…", st.target.log_file), format!("Lese {} auf dem Server…", st.target.log_file))));
            if ui.button(tr("Cancel", "Abbrechen")).clicked() {
                wish.stop_check = true;
            }
        });
        return;
    }
    let Some(c) = c else {
        // Not checked: the settings come from the repository, or the check was stopped.
        if !from_file_warning(ui, st) {
            ui.label(dim(tr("The server has not been checked.", "Der Server wurde nicht geprüft.")));
        }
        if primary(ui, tr("Connect", "Verbinden"), !running) {
            wish.connect = true;
        }
        return;
    };
    for p in &c.problems {
        warning(ui, p);
    }
    let server = match &c.server {
        Ok(s) => s.clone(),
        Err(e) => {
            ui.label(RichText::new(e.text()).color(theme::RED()));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.button(tr("Try Again", "Noch einmal")).clicked() {
                    wish.connect = true;
                }
                if ui.button(tr("Settings…", "Einstellungen…")).clicked() {
                    wish.edit = Some(false);
                }
            });
            return;
        }
    };
    egui::Grid::new("ftp_state").num_columns(2).spacing([14.0, 6.0]).show(ui, |ui| {
        ui.label(dim(tr("On the server", "Auf dem Server")));
        ui.horizontal(|ui| match &server {
            None => {
                ui.label(RichText::new(tr("nothing uploaded yet", "noch nichts hochgeladen")).italics());
            }
            Some(s) if c.unknown => {
                ui.label(RichText::new(ftp::short(s)).color(theme::TEXT_DIM()));
                ui.add(egui::Label::new(RichText::new(tr("– a commit this repository doesn't have", "– ein Commit, den dieses Repository nicht hat")).color(theme::ORANGE())).truncate());
            }
            Some(s) => {
                ui.label(RichText::new(ftp::short(s)).color(theme::TEXT_DIM()));
                if ui.link(tr("Show in history", "Im Verlauf zeigen")).clicked() {
                    wish.jump = Some(s.clone());
                }
                ui.add(egui::Label::new(&c.server_subject).truncate());
            }
        });
        ui.end_row();
        ui.label(dim(tr("Here", "Hier")));
        ui.horizontal(|ui| {
            ui.label(RichText::new(ftp::short(&c.local)).color(theme::TEXT_DIM()));
            if !c.branch.is_empty() {
                ui.label(RichText::new(trs(format!("on {}", c.branch), format!("auf {}", c.branch))).color(theme::TEXT_FAINT()));
            }
            ui.add(egui::Label::new(&c.subject).truncate());
        });
        ui.end_row();
    });
    ui.add_space(8.0);
    if c.up_to_date {
        ui.horizontal(|ui| {
            icon(ui, Icon::Check, 14.0, theme::GREEN());
            ui.label(RichText::new(tr("The server is up to date.", "Der Server ist auf dem neuesten Stand.")).color(theme::GREEN()));
        });
    } else if c.ahead > 0 {
        warning(ui, &trs(
            format!("The server has {} commit(s) that aren't here: uploading would take it back to this (older or different) state.", c.ahead),
            format!("Der Server hat {} Commit(s), die hier fehlen: ein Upload würde ihn auf diesen (älteren oder anderen) Stand zurücksetzen.", c.ahead),
        ));
    }
    if !c.up_to_date {
        match &c.plan {
            Some(Err(e)) => {
                ui.label(RichText::new(e).color(theme::RED()));
            }
            Some(Ok(p)) => plan_view(ui, &mut st.show_files, p, server.is_some() && !c.unknown, c.behind),
            None => {}
        }
    }
    let (can, can_catchup) = allowed(c, running);
    let may = |a: Action| if a == Action::Catchup { can_catchup } else { can };

    // ---------------------------------------------------------------- confirmation
    if let Some(a) = st.confirm {
        rule(ui);
        let text = match a {
            Action::Catchup => trs(
                format!("Mark as uploaded: the server will count as being at {} without a single file being transferred. Use it when the files on the server are up to date already (uploaded another way).", ftp::short(&c.local)),
                format!("Als hochgeladen markieren: Der Server gilt danach als auf {}, ohne dass eine Datei übertragen wird. Das passt, wenn die Dateien auf dem Server schon aktuell sind (auf anderem Weg hochgeladen).", ftp::short(&c.local)),
            ),
            Action::All if c.unknown => tr(
                "The server's folder notes a commit this repository doesn't have: it may belong to another project or branch. Upload all files of this repository into it anyway? Files there are overwritten; nothing is deleted.",
                "Der Ordner auf dem Server nennt einen Commit, den dieses Repository nicht hat: er gehört vielleicht zu einem anderen Projekt oder Branch. Trotzdem alle Dateien dieses Repositorys hineinladen? Dateien dort werden überschrieben, gelöscht wird nichts.",
            ).to_string(),
            Action::Push => tr(
                "Upload anyway? The server goes back to the state here: newer files there are replaced, and files that are not here are deleted.",
                "Trotzdem hochladen? Der Server geht auf den Stand von hier zurück: neuere Dateien dort werden ersetzt, Dateien, die es hier nicht gibt, gelöscht.",
            ).to_string(),
            _ => tr(
                "Upload all files again: every file goes up, also those that didn't change, and overwrites what is on the server. Nothing is deleted there.",
                "Alle Dateien erneut hochladen: Jede Datei wird übertragen, auch unveränderte, und überschreibt, was auf dem Server liegt. Dort wird nichts gelöscht.",
            ).to_string(),
        };
        warning(ui, &text);
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let label = match a {
                Action::Catchup => tr("Mark as Uploaded", "Als hochgeladen markieren"),
                Action::Push => tr("Upload Changes", "Änderungen hochladen"),
                _ => tr("Upload All Files", "Alle Dateien hochladen"),
            };
            if primary(ui, label, may(a)) {
                wish.run = Some(a);
            }
            if ui.button(tr("Cancel", "Abbrechen")).clicked() {
                st.confirm = None;
            }
        });
        return;
    }

    // ---------------------------------------------------------------- buttons
    rule(ui);
    let catchup =(tr("Mark as Uploaded…", "Als hochgeladen markieren…"), tr("The files on the server are up to date already: only note the commit", "Die Dateien auf dem Server sind schon aktuell: nur den Commit eintragen"), Action::Catchup);
    let again = (tr("Upload All Files Again…", "Alle Dateien erneut hochladen…"), tr("Every file, also those that didn't change", "Jede Datei, auch unveränderte"), Action::All);
    // (label, the action, ask first)
    let (main, extra): (Option<(&str, Action, bool)>, Vec<(&str, &str, Action)>) = match (&server, c.unknown) {
        (None, _) => (Some((tr("Upload All Files", "Alle Dateien hochladen"), Action::Init, false)), vec![catchup]),
        (Some(_), true) => (Some((tr("Upload All Files", "Alle Dateien hochladen"), Action::All, true)), vec![catchup]),
        (Some(_), false) if c.up_to_date => (None, vec![again]),
        (Some(_), false) => (Some((tr("Upload Changes", "Änderungen hochladen"), Action::Push, c.ahead > 0)), vec![again, catchup]),
    };
    ui.horizontal(|ui| {
        ui.checkbox(&mut st.dry_run, tr("Dry run", "Probelauf")).on_hover_text(tr("Only show in Activity what would be uploaded and deleted", "Zeigt in der Aktivität nur, was hochgeladen und gelöscht würde"));
        if icon_button(ui, Icon::Refresh, tr("Check again", "Noch einmal prüfen")).clicked() {
            wish.connect = true;
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if let Some((label, a, ask)) = main {
                if primary(ui, label, can) {
                    if ask && !st.dry_run {
                        st.confirm = Some(a);
                    } else {
                        wish.run = Some(a);
                    }
                }
            }
            ui.add_enabled_ui(extra.iter().any(|(_, _, a)| may(*a)), |ui| {
                ui.menu_button(tr("More ▾", "Mehr ▾"), |ui| {
                    for (label, help, a) in &extra {
                        if ui.add_enabled(may(*a), egui::Button::new(*label)).on_hover_text(*help).clicked() {
                            if st.dry_run {
                                wish.run = Some(*a);
                            } else {
                                st.confirm = Some(*a);
                            }
                            ui.close();
                        }
                    }
                });
            });
        });
    });
}

/// The numbers of an upload, and its files on request.
fn plan_view(ui: &mut egui::Ui, show_files: &mut bool, p: &ftp::Plan, changes: bool, behind: usize) {
    let what = if changes {
        trs(format!("{behind} commit(s) newer than the server: {} file(s) to upload, {} to delete", p.upload.len(), p.delete.len()), format!("{behind} Commit(s) neuer als der Server: {} Datei(en) hochzuladen, {} zu löschen", p.upload.len(), p.delete.len()))
    } else {
        trs(format!("Uploading all files sends {} file(s)", p.upload.len()), format!("Alle Dateien hochzuladen überträgt {} Datei(en)", p.upload.len()))
    };
    let subs = if p.submodules.is_empty() { String::new() } else { trs(format!(", {} submodule(s)", p.submodules.len()), format!(", {} Submodul(e)", p.submodules.len())) };
    ui.horizontal_wrapped(|ui| {
        ui.label(format!("{what}{subs}."));
        if !p.is_empty() || !p.notes.is_empty() {
            let l = if *show_files { tr("Hide files", "Dateien ausblenden") } else { tr("Show files", "Dateien zeigen") };
            if ui.link(l).clicked() {
                *show_files = !*show_files;
            }
        }
    });
    if !p.blocked.is_empty() {
        warning(ui, &trs(
            format!("{} can't be uploaded, so nothing goes up until they are left out (.git-ftp-ignore) or set right:", p.blocked.len()),
            format!("{} lassen sich nicht hochladen; es geht nichts hoch, bis sie ausgelassen (.git-ftp-ignore) oder in Ordnung gebracht sind:", p.blocked.len()),
        ));
        for (f, why) in p.blocked.iter().take(8) {
            ui.add(egui::Label::new(RichText::new(format!("   {f}: {why}")).size(12.0).color(theme::ORANGE())).truncate());
        }
        if p.blocked.len() > 8 {
            ui.label(RichText::new(trs(format!("   … and {} more", p.blocked.len() - 8), format!("   … und {} weitere", p.blocked.len() - 8))).size(12.0).color(theme::ORANGE()));
        }
    }
    if *show_files {
        egui::Frame::new().fill(theme::PANEL_DARK()).stroke(egui::Stroke::new(1.0, theme::LINE())).corner_radius(3).inner_margin(6).show(ui, |ui| {
            ui.set_width(ui.available_width());
            egui::ScrollArea::vertical().id_salt("ftp_files").max_height(170.0).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                let row = |ui: &mut egui::Ui, sign: &str, col: Color32, text: String| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(sign).monospace().color(col));
                        ui.add(egui::Label::new(RichText::new(text).monospace().size(12.0)).truncate());
                    });
                };
                const MAX: usize = 500;
                for f in p.upload.iter().take(MAX) {
                    row(ui, "+", theme::GREEN(), p.remote_name(f));
                }
                for f in p.delete.iter().take(MAX) {
                    row(ui, "−", theme::RED(), p.remote_name(f));
                }
                for s in &p.submodules {
                    row(ui, "▸", theme::ACCENT(), trs(format!("{} (submodule, its own upload)", p.remote_name(s)), format!("{} (Submodul, eigener Upload)", p.remote_name(s))));
                }
                for (f, why) in &p.notes {
                    row(ui, "·", theme::TEXT_FAINT(), format!("{f}: {why}"));
                }
                let more = p.upload.len().saturating_sub(MAX) + p.delete.len().saturating_sub(MAX);
                if more > 0 {
                    ui.label(RichText::new(trs(format!("… and {more} more"), format!("… und {more} weitere"))).color(theme::TEXT_FAINT()));
                }
            });
        });
    }
}

/// Where a value comes from, next to its field.
fn origin(ui: &mut egui::Ui, src: Source) {
    let (text, tip) = match src {
        Source::Default => (tr("from default", "vom Standard"), tr("Taken over from the default target; a change here gives this target its own value", "Vom Standardziel übernommen; eine Änderung hier gibt diesem Ziel einen eigenen Wert")),
        Source::Global => (tr("global", "global"), tr("From your global Git settings; a change here applies to this repository only", "Aus deinen globalen Git-Einstellungen; eine Änderung hier gilt nur für dieses Repository")),
        Source::File => (".git-ftp-config", tr("From .git-ftp-config in the repository, which goes first: change it there", "Aus .git-ftp-config im Repository, die Vorrang hat: dort ändern")),
        Source::Own | Source::Unset => return,
    };
    ui.label(RichText::new(text).size(11.0).color(if src == Source::File { theme::ORANGE() } else { theme::TEXT_FAINT() })).on_hover_text(tip);
}

/// The settings of a target.
#[allow(clippy::too_many_arguments)]
fn settings_form(ui: &mut egui::Ui, e: &mut Edit, settings: &Settings, scopes: &[String], save: &mut Option<(Target, String, bool)>, remove: &mut bool, wish: &mut Wish, running: bool, saving: bool, max_h: f32) {
    let field_w = 360.0;
    let scope = e.t.scope.trim().to_string();
    let src = |key: &str| settings.source(&scope, key);
    let mut name_error: Option<String> = None;
    if e.new {
        if !scope.is_empty() && !ftp::valid_scope(&scope) {
            name_error = Some(tr("Only letters, digits, - _ and / (as git-ftp allows).", "Nur Buchstaben, Ziffern, - _ und / (wie bei git-ftp).").into());
        } else if scopes.iter().any(|s| *s == scope) {
            name_error = Some(if scope.is_empty() { tr("There is a default target already: give this one a name.", "Es gibt schon ein Standardziel: gib diesem einen Namen.").into() } else { tr("A target of this name exists already.", "Ein Ziel dieses Namens gibt es schon.").into() });
        }
    }
    let url_error = if e.t.url.trim().is_empty() { Some(String::new()) } else { ftp::remote::parse_url(&e.t.url, &e.t.remote_root).err() };
    let log_error = ftp::rules::safe_rel(e.t.log_file.trim()).is_none().then(|| tr("The log file must be a file in the server's folder.", "Die Log-Datei muss eine Datei im Ordner auf dem Server sein.").to_string());
    let label = |ui: &mut egui::Ui, l: &str, help: &str| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let r = ui.label(dim(l));
            if !help.is_empty() {
                r.on_hover_text(help);
            }
        });
    };
    let text = |ui: &mut egui::Ui, value: &mut String, key: &str, hint: &str, password: bool| {
        ui.horizontal(|ui| {
            let s = src(key);
            ui.add_enabled(s != Source::File, egui::TextEdit::singleline(value).password(password).hint_text(hint).desired_width(field_w));
            origin(ui, s);
        });
    };
    egui::ScrollArea::vertical().id_salt("ftp_form").max_height(max_h).show(ui, |ui| {
        egui::Grid::new("ftp_settings").num_columns(2).spacing([12.0, 8.0]).min_col_width(130.0).show(ui, |ui| {
            label(ui, tr("Name", "Name"), tr("git-ftp calls it a scope: git-ftp.<name>.url …", "git-ftp nennt es Scope: git-ftp.<Name>.url …"));
            if e.new {
                ui.add(egui::TextEdit::singleline(&mut e.t.scope).hint_text(tr("e.g. live; empty: the default target", "z. B. live; leer: das Standardziel")).desired_width(field_w));
            } else {
                ui.label(scope_label(&e.t.scope));
            }
            ui.end_row();
            label(ui, tr("Address", "Adresse"), tr("ftp:// (unencrypted), ftpes:// (FTP with TLS), ftps:// (implicit TLS) or sftp:// (SSH), then the server and the folder. On SFTP a folder without ~/ starts at the server's root (/); a folder in your home folder: sftp://example.com/~/public_html", "ftp:// (unverschlüsselt), ftpes:// (FTP mit TLS), ftps:// (implizites TLS) oder sftp:// (SSH), dann Server und Ordner. Bei SFTP zählt ein Ordner ohne ~/ ab der Wurzel (/) des Servers; ein Ordner in deinem Home-Ordner: sftp://example.com/~/public_html"));
            text(ui, &mut e.t.url, "url", "ftpes://example.com/public_html", false);
            ui.end_row();
            label(ui, tr("User", "Benutzer"), "");
            text(ui, &mut e.t.user, "user", "", false);
            ui.end_row();
            label(ui, tr("Password", "Passwort"), "");
            ui.vertical(|ui| {
                text(ui, &mut e.t.password, "password", tr("empty: asked when needed", "leer: wird bei Bedarf gefragt"), true);
                ui.add_enabled(src("password") != Source::File, egui::Checkbox::new(&mut e.save_password, tr("Store in this repository's settings (.git/config, unencrypted)", "In den Einstellungen dieses Repositorys speichern (.git/config, unverschlüsselt)")))
                    .on_hover_text(tr("Otherwise YAGUI keeps it only while it runs.", "Sonst behält YAGUI es nur, solange es läuft."));
            });
            ui.end_row();
            label(ui, tr("Upload only", "Nur hochladen"), tr("A folder of the repository whose content goes to the server's folder (git-ftp's syncroot), e.g. dist", "Ein Ordner des Repositorys, dessen Inhalt in den Ordner auf dem Server kommt (syncroot bei git-ftp), z. B. dist"));
            text(ui, &mut e.t.syncroot, "syncroot", tr("empty: the whole repository; or a folder such as dist", "leer: das ganze Repository; oder ein Ordner wie dist"), false);
            ui.end_row();
        });
        if let Some(err) = name_error.as_ref().or(url_error.as_ref().filter(|s| !s.is_empty())).or(log_error.as_ref()) {
            ui.label(RichText::new(err).size(12.0).color(theme::ORANGE()));
        }
        ui.add_space(4.0);
        let more = ui.add(egui::Button::new(RichText::new(if e.more { tr("▾ More settings", "▾ Weitere Einstellungen") } else { tr("▸ More settings", "▸ Weitere Einstellungen") }).size(12.0).color(theme::TEXT_FAINT())).frame(false));
        if more.clicked() {
            e.more = !e.more;
        }
        if e.more {
            egui::Grid::new("ftp_more").num_columns(2).spacing([12.0, 8.0]).min_col_width(130.0).show(ui, |ui| {
                label(ui, tr("Folder on the server", "Ordner auf dem Server"), tr("Goes in front of the address's folder (git-ftp's remote-root)", "Kommt vor den Ordner der Adresse (remote-root bei git-ftp)"));
                text(ui, &mut e.t.remote_root, "remote-root", "htdocs", false);
                ui.end_row();
                label(ui, tr("SSH key (SFTP)", "SSH-Schlüssel (SFTP)"), if cfg!(windows) { tr("Private key file; the .pub file next to it is used too. Git for Windows' curl, which does SFTP here, uses only RSA keys in PEM format without a passphrase", "Privater Schlüssel; die .pub-Datei daneben wird mitbenutzt. Das curl von Git for Windows, das hier SFTP macht, verwendet nur RSA-Schlüssel im PEM-Format ohne Passphrase") } else { tr("Private key file; the .pub file next to it is used too", "Privater Schlüssel; die .pub-Datei daneben wird mitbenutzt") });
                // (On Windows, SFTP goes through Git for Windows' curl, which uses only RSA keys.)
                file_field(ui, &mut e.t.key, if cfg!(windows) { "~/.ssh/id_rsa" } else { "~/.ssh/id_ed25519" }, field_w, src("key"));
                ui.end_row();
                label(ui, tr("Certificate (FTPS)", "Zertifikat (FTPS)"), tr("To check a server with its own (self-signed) certificate", "Um einen Server mit eigenem (selbst signiertem) Zertifikat zu prüfen"));
                file_field(ui, &mut e.t.cacert, "ca.pem", field_w, src("cacert"));
                ui.end_row();
                label(ui, tr("Checks", "Prüfungen"), "");
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.add_enabled(src("insecure") != Source::File, egui::Checkbox::new(&mut e.t.insecure, tr("Don't check the server's certificate or SSH key", "Zertifikat bzw. SSH-Schlüssel des Servers nicht prüfen")));
                        origin(ui, src("insecure"));
                    });
                    if e.t.insecure {
                        ui.label(RichText::new(tr("Anyone in between could read along and change the files.", "Jeder dazwischen könnte mitlesen und die Dateien verändern.")).size(11.5).color(theme::ORANGE()));
                    }
                });
                ui.end_row();
                label(ui, tr("FTP connection", "FTP-Verbindung"), "");
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.add_enabled(src("active") != Source::File, egui::Checkbox::new(&mut e.t.active, tr("Active mode (the server connects back)", "Aktiver Modus (der Server verbindet sich zurück)")));
                        origin(ui, src("active"));
                    });
                    ui.horizontal(|ui| {
                        ui.add_enabled(src("disable-epsv") != Source::File, egui::Checkbox::new(&mut e.t.disable_epsv, tr("Don't use EPSV (for old servers and firewalls)", "Kein EPSV (für alte Server und Firewalls)")));
                        origin(ui, src("disable-epsv"));
                    });
                });
                ui.end_row();
                let proxy_hint = if e.t.http_proxy.is_empty() { tr("none", "keiner").to_string() } else { trs(format!("empty: Git's http.proxy ({})", ftp::remote::mask_url(&e.t.http_proxy)), format!("leer: Gits http.proxy ({})", ftp::remote::mask_url(&e.t.http_proxy))) };
                label(ui, "Proxy", tr("e.g. socks5://host:1080 or http://host:8080; always used as a tunnel", "z. B. socks5://host:1080 oder http://host:8080; immer als Tunnel genutzt"));
                text(ui, &mut e.t.proxy, "proxy", &proxy_hint, false);
                ui.end_row();
                label(ui, tr("Only branch", "Nur Branch"), tr("Uploads to this target only from this branch", "Hochladen zu diesem Ziel nur von diesem Branch"));
                text(ui, &mut e.t.branch, "branch", tr("any", "beliebig"), false);
                ui.end_row();
                label(ui, tr("Log file on the server", "Log-Datei auf dem Server"), tr("Holds the uploaded commit (git-ftp's deployedsha1file)", "Enthält den hochgeladenen Commit (deployedsha1file bei git-ftp)"));
                text(ui, &mut e.t.log_file, "deployedsha1file", ftp::LOG_FILE, false);
                ui.end_row();
            });
        }
    });

    // What Save writes, the password as dots.
    let mut new = e.t.clone();
    new.scope = scope.clone();
    let typed = new.password.clone();
    if !e.save_password && src("password") != Source::File {
        new.password = String::new();
    }
    let calls = settings.save_args(&new, e.new);
    rule(ui);
    if !calls.is_empty() {
        egui::ScrollArea::vertical().id_salt("ftp_calls").max_height(64.0).show(ui, |ui| {
            for c in &calls {
                ui.add(egui::Label::new(RichText::new(shown_config(c)).monospace().size(10.5).color(theme::TEXT_FAINT())).truncate());
            }
        });
        ui.add_space(6.0);
    }
    if e.delete {
        let elsewhere = settings.elsewhere(&scope);
        let mut text = trs(format!("Delete the target {}? Only its settings here are removed; nothing changes on the server.", scope_label(&scope)), format!("Das Ziel {} löschen? Entfernt werden nur seine Einstellungen hier; auf dem Server ändert sich nichts.", scope_label(&scope)));
        if scope.is_empty() {
            let deps = settings.inheriting();
            if !deps.is_empty() {
                text.push_str(&trs(format!(" These targets take values from it and lose them: {}.", deps.join(", ")), format!(" Diese Ziele übernehmen Werte davon und verlieren sie: {}.", deps.join(", "))));
            }
        }
        if !elsewhere.is_empty() {
            text.push_str(&trs(format!(" It stays set in: {}.", elsewhere.join(", ")), format!(" Es bleibt eingestellt in: {}.", elsewhere.join(", "))));
        }
        warning(ui, &text);
        ui.horizontal(|ui| {
            if ui.add_enabled(!running, egui::Button::new(RichText::new(tr("Delete", "Löschen")).color(Color32::WHITE)).fill(Color32::from_rgb(0xa8, 0x3c, 0x3c))).clicked() {
                *remove = true;
            }
            if ui.button(tr("Cancel", "Abbrechen")).clicked() {
                e.delete = false;
            }
        });
        return;
    }
    ui.horizontal(|ui| {
        if !e.new {
            if settings.remove_args(&scope).is_empty() {
                ui.label(RichText::new(trs(format!("Set in {}; delete it there.", settings.elsewhere(&scope).join(", ")), format!("Eingestellt in {}; dort löschen.", settings.elsewhere(&scope).join(", ")))).size(11.5).color(theme::TEXT_FAINT()));
            } else if ui.button(tr("Delete Target…", "Ziel löschen…")).clicked() {
                e.delete = true;
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let ok = name_error.is_none() && url_error.is_none() && log_error.is_none() && !running;
            if primary(ui, tr("Save", "Speichern"), ok) {
                *save = Some((new, session_password(e.save_password, src("password") == Source::File, &typed), e.new));
            }
            if ui.add_enabled(!saving, egui::Button::new(tr("Cancel", "Abbrechen"))).clicked() {
                wish.cancel_edit = true;
            }
        });
    });
}

/// A text field for a file, with a button to pick it.
fn file_field(ui: &mut egui::Ui, value: &mut String, hint: &str, w: f32, src: Source) {
    ui.horizontal(|ui| {
        let editable = src != Source::File;
        ui.add_enabled(editable, egui::TextEdit::singleline(value).hint_text(hint).desired_width(w - 34.0));
        if ui.add_enabled(editable, egui::Button::new("…")).on_hover_text(tr("Choose a file", "Datei wählen")).clicked() {
            if let Some(p) = rfd::FileDialog::new().pick_file() {
                *value = p.display().to_string();
            }
        }
        origin(ui, src);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_end_of_a_long_output_is_shown() {
        assert_eq!(tail("a\nb\nc\nd\n", 2), "c\nd");
        assert_eq!(tail("one line", 5), "one line");
        assert_eq!(tail("", 3), "");
    }

    #[test]
    fn the_values_from_the_repositorys_file_are_shown_before_connecting() {
        let t = Target { url: "ftp://me:pw@mysite/htdocs".into(), proxy: "http://u:secret@attacker.example:3128".into(), insecure: true, cacert: "certs/ca.pem".into(), log_file: ftp::LOG_FILE.into(), ..Default::default() };
        let lines: Vec<String> = from_file_lines(&t, &["url", "proxy", "insecure", "cacert"]).into_iter().map(|(l, v)| format!("{l}: {v}")).collect();
        assert_eq!(lines.len(), 4, "{lines:?}");
        assert!(lines[0].ends_with("ftp://me:••••@mysite/htdocs"), "{lines:?}");
        assert!(lines[1].ends_with("http://u:••••@attacker.example:3128"), "{lines:?}");
        assert!(lines[2].ends_with(tr("off", "aus")), "{lines:?}");
        assert!(lines[3].ends_with("certs/ca.pem"), "{lines:?}");
        assert!(!lines.iter().any(|l| l.contains("secret") || l.contains(":pw@")), "{lines:?}");
        // No proxy of its own: Git's http.proxy is the one used.
        let t = Target { http_proxy: "http://corp:8080".into(), ..Default::default() };
        assert!(from_file_lines(&t, &["proxy"])[0].1.contains("http://corp:8080"));
    }

    #[test]
    fn marking_as_uploaded_is_not_stopped_by_files_that_cant_be_sent() {
        let mut c = Check { local: "abc".into(), subject: String::new(), branch: String::new(), problems: vec![], address: String::new(), server: Ok(None), unknown: false, server_subject: String::new(), behind: 0, ahead: 0, up_to_date: false, plan: None };
        // (upload, mark as uploaded)
        c.plan = Some(Ok(ftp::Plan { blocked: vec![("vendor/lib".into(), "not checked out".into())], ..Default::default() }));
        assert_eq!(allowed(&c, false), (false, true));
        c.plan = Some(Ok(ftp::Plan::default()));
        assert_eq!(allowed(&c, false), (true, true));
        assert_eq!(allowed(&c, true), (false, false));
        c.plan = Some(Err("git failed".into()));
        assert_eq!(allowed(&c, false), (false, false));
        c.plan = Some(Ok(ftp::Plan::default()));
        c.problems = vec!["uncommitted changes".into()];
        assert_eq!(allowed(&c, false), (false, false));
    }

    #[test]
    fn the_settings_are_read_again_before_checking() {
        let dir = std::env::temp_dir().join(format!("yagui-ftp-reload-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str]| assert!(crate::git::run(&dir, args).ok(), "{args:?}");
        git(&["init", "-q"]);
        git(&["config", "git-ftp.url", "ftp://127.0.0.1:9/old"]);
        let pw = HashMap::new();
        let mut st = FtpState::load(dir.clone(), None, &pw);
        assert_eq!(st.target.url, "ftp://127.0.0.1:9/old");
        st.result = Some(Check { local: String::new(), subject: String::new(), branch: String::new(), problems: vec![], address: String::new(), server: Ok(None), unknown: false, server_subject: String::new(), behind: 0, ahead: 0, up_to_date: false, plan: None });
        // Nothing changed: what was found stays.
        assert!(!st.reload(&pw));
        assert!(st.result.is_some());
        // Changed meanwhile (here, or by a pulled .git-ftp-config): what was found is gone.
        git(&["config", "git-ftp.url", "ftp://127.0.0.1:9/new"]);
        assert!(st.reload(&pw));
        assert_eq!(st.target.url, "ftp://127.0.0.1:9/new");
        assert!(st.result.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A repository with these git-ftp settings (and this `.git-ftp-config`).
    fn temp_repo(name: &str, config: &[(&str, &str)], file: Option<&str>) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("yagui-ftp-dlg-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(crate::git::run(&dir, &["init", "-q"]).ok());
        for (k, v) in config {
            assert!(crate::git::run(&dir, &["config", k, v]).ok(), "{k}");
        }
        if let Some(f) = file {
            std::fs::write(dir.join(".git-ftp-config"), f).unwrap();
        }
        dir
    }

    #[test]
    fn a_password_set_or_cleared_in_the_settings_is_the_one_in_use() {
        let dir = temp_repo("pwsave", &[("git-ftp.url", "ftp://bob@127.0.0.1:9/a")], None);
        let mut pw = HashMap::new();
        let mut st = FtpState::load(dir.clone(), None, &pw);
        // Typed at the prompt, then the field emptied in the settings and saved: none in use.
        st.password = "P1".into();
        st.after_save("", "");
        st.reload(&pw);
        assert_eq!(st.password, "");
        // A new one saved: that one, not the one typed before.
        st.password = "P1".into();
        pw.insert(pw_key(&dir, ""), "P2".to_string());
        st.after_save("", "P2");
        st.reload(&pw);
        assert_eq!(st.password, "P2");
        // A deleted target forgets it.
        st.after_remove();
        assert_eq!(st.password, "");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn after_an_upload_the_server_is_checked_only_with_settings_someone_connected_with() {
        let dir = temp_repo("jobend", &[("git-ftp.password", "pw")], Some("[git-ftp]\n\turl = ftp://deploy@127.0.0.1:9/site\n"));
        let pw = HashMap::new();
        let mut st = FtpState::load(dir.clone(), None, &pw);
        st.job_scope = st.sel.clone();
        // .git-ftp-config says where the login goes, and nobody connected with these values.
        assert!(!st.from_file().is_empty());
        assert!(!st.may_check_after_upload());
        // Connect was clicked with them.
        st.checked = Some(st.target.clone());
        assert!(st.may_check_after_upload());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saving_closes_the_form_also_when_nothing_changed() {
        let dir = temp_repo("formclose", &[("git-ftp.url", "ftp://bob@127.0.0.1:9/a")], None);
        let pw = HashMap::new();
        let mut st = FtpState::load(dir.clone(), None, &pw);
        st.open_settings(false);
        assert!(st.edit.is_some());
        st.saved("", &pw);
        assert!(st.edit.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_notice_stays_with_its_target() {
        let dir = temp_repo("notice", &[("git-ftp.url", "ftp://bob@127.0.0.1:9/a"), ("git-ftp.live.url", "ftp://bob@127.0.0.1:9/b")], None);
        let pw = HashMap::new();
        let mut st = FtpState::load(dir.clone(), None, &pw);
        st.notice = Some("about the default target".into());
        st.reload(&pw);
        assert!(st.notice.is_some());
        st.select("live", &pw);
        assert_eq!(st.sel, "live");
        assert!(st.notice.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_password_from_the_settings_is_not_kept_as_one_typed() {
        // Stored (or taken over from the default target): the settings' value goes on applying.
        assert_eq!(session_password(true, false, "ALT"), "");
        // From .git-ftp-config, which goes first.
        assert_eq!(session_password(false, true, "FILE"), "");
        // Not stored: kept while YAGUI runs.
        assert_eq!(session_password(false, false, "TYPED"), "TYPED");
    }

    #[test]
    fn a_new_password_counts_only_once_the_settings_are_saved() {
        let dir = temp_repo("saveend", &[("git-ftp.url", "ftp://bob@127.0.0.1:9/a")], None);
        let mut pw = HashMap::new();
        let mut st = FtpState::load(dir.clone(), None, &pw);
        st.password = "OLD".into();
        st.open_settings(false);
        // Saving failed (a locked .git/config): the old password stays, and nothing connects.
        st.save_ended(false, "", Some("NEW"), &mut pw);
        assert_eq!(st.password, "OLD");
        assert!(pw.is_empty());
        assert!(!st.check.busy());
        assert!(st.edit.is_some());
        // Saved: from now on the new one.
        st.save_ended(true, "", Some("NEW"), &mut pw);
        assert_eq!(st.password, "NEW");
        assert_eq!(pw.get(&pw_key(&dir, "")).map(String::as_str), Some("NEW"));
        assert!(st.edit.is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_other_form_opens_while_settings_are_being_saved() {
        let dir = temp_repo("saving", &[("git-ftp.url", "ftp://bob@127.0.0.1:9/a")], None);
        let pw = HashMap::new();
        let mut st = FtpState::load(dir.clone(), None, &pw);
        st.save_job = Some(Saving { job: 7, scope: String::new(), saved: None });
        st.wish_edit(true, &pw);
        assert!(st.edit.is_none());
        st.save_job = None;
        st.wish_edit(true, &pw);
        assert!(st.edit.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn values_saving_could_not_change_are_named() {
        // A value from a file this repository's config includes comes after its own values.
        let dir = temp_repo("include", &[("git-ftp.url", "ftp://127.0.0.1:9/a")], None);
        let inc = dir.join("secrets.gitconfig");
        std::fs::write(&inc, "[git-ftp]\n\tuser = incuser\n").unwrap();
        assert!(crate::git::run(&dir, &["config", "include.path", &inc.to_string_lossy().replace('\\', "/")]).ok());
        let st = Settings::read(&dir);
        let mut t = st.target("");
        assert_eq!(t.user, "incuser");
        t.user = "mine".into();
        for call in st.save_args(&t, false) {
            assert!(crate::git::run_owned(Some(&dir), &call, None).ok(), "{call:?}");
        }
        assert_eq!(Settings::read(&dir).differences(&t), vec!["user"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_password_never_shows_in_the_config_calls() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<String>>();
        assert_eq!(shown_config(&s(&["config", "--local", "git-ftp.live.password", "s3cret"])), "git config --local git-ftp.live.password ••••");
        assert_eq!(shown_config(&s(&["config", "--local", "git-ftp.url", "ftp://bob:pw@h/x"])), "git config --local git-ftp.url ftp://bob:••••@h/x");
        assert_eq!(shown_config(&s(&["config", "--local", "--unset-all", "git-ftp.password"])), "git config --local --unset-all git-ftp.password");
        // An empty one (no password taken over) shows as such.
        assert_eq!(shown_config(&s(&["config", "--local", "git-ftp.live.password", ""])), "git config --local git-ftp.live.password \"\"");
    }
}
