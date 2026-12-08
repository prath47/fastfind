//! The FastFind window.

use crate::platform;
use eframe::egui::{
    self, Align, Color32, FontData, FontDefinitions, FontFamily, FontId, Key, Layout, Margin,
    Modifiers, RichText, Sense, TextEdit,
};
use egui_extras::{Column, TableBuilder};
use fastfind::builder::{self, Built, DriveReport};
use fastfind::index::{Index, NO_PARENT};
use fastfind::search::{search, Query};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, RwLock};
use std::time::{Duration, Instant};

/// Most results kept per search (the list scrolls; total count is always shown).
const LIMIT: usize = 20_000;
const ROW_HEIGHT: f32 = 24.0;
const ACCENT: Color32 = Color32::from_rgb(37, 99, 235);

pub fn setup_fonts(ctx: &egui::Context) {
    let (main, fallbacks) = platform::system_fonts();
    let mut defs = FontDefinitions::default();
    if let Some(bytes) = main {
        defs.font_data.insert("segoe".into(), Arc::new(FontData::from_owned(bytes)));
        defs.families.entry(FontFamily::Proportional).or_default().insert(0, "segoe".into());
    }
    for (i, bytes) in fallbacks.into_iter().enumerate() {
        let name = format!("fallback{i}");
        defs.font_data.insert(name.clone(), Arc::new(FontData::from_owned(bytes)));
        for fam in [FontFamily::Proportional, FontFamily::Monospace] {
            defs.families.entry(fam).or_default().push(name.clone());
        }
    }
    ctx.set_fonts(defs);
}

enum Phase {
    Indexing {
        progress: Arc<AtomicUsize>,
        rx: mpsc::Receiver<Built>,
        started: Instant,
    },
    Ready {
        index: Arc<RwLock<Index>>,
        drives: Vec<DriveReport>,
        needs_admin: bool,
        took: f64,
    },
}

#[derive(Clone, Copy)]
enum Action {
    Open,
    Reveal,
    CopyPath,
    CopyName,
}

pub struct App {
    phase: Phase,
    query: String,
    /// The query text and index version the current results came from.
    searched: Option<(String, u64)>,
    last_refresh: Instant,
    results: Vec<u32>,
    total: usize,
    elapsed_ms: f64,
    selected: Option<usize>,
    scroll_to: Option<usize>,
    toast: Option<(String, Instant)>,
    show_help: bool,
    is_admin: bool,
}

impl App {
    pub fn new(ctx: egui::Context) -> Self {
        let progress = Arc::new(AtomicUsize::new(0));
        let (tx, rx) = mpsc::channel();
        let p = progress.clone();
        std::thread::spawn(move || {
            let built = builder::build(&[], &p);
            let _ = tx.send(built);
            ctx.request_repaint();
        });
        App {
            phase: Phase::Indexing { progress, rx, started: Instant::now() },
            query: String::new(),
            searched: None,
            last_refresh: Instant::now(),
            results: Vec::new(),
            total: 0,
            elapsed_ms: 0.0,
            selected: None,
            scroll_to: None,
            toast: None,
            show_help: false,
            is_admin: platform::is_admin(),
        }
    }

    fn poll_indexing(&mut self, ctx: &egui::Context) {
        if let Phase::Indexing { rx, started, .. } = &self.phase {
            match rx.try_recv() {
                Ok(built) => {
                    let took = started.elapsed().as_secs_f64();
                    let (index, drives, needs_admin) = built.start();
                    self.phase = Phase::Ready { index, drives, needs_admin, took };
                    self.searched = None;
                }
                Err(_) => ctx.request_repaint_after(Duration::from_millis(100)),
            }
        }
    }

    /// Re-runs the search when the text changes, and about once a second when files
    /// change on disk (live updates), so the list stays current.
    fn maybe_search(&mut self, ctx: &egui::Context) {
        let Phase::Ready { index, .. } = &self.phase else { return };
        let idx = index.read().unwrap();
        let query_changed = self.searched.as_ref().is_none_or(|(q, _)| *q != self.query);
        let index_changed = self.searched.as_ref().is_some_and(|(_, v)| *v != idx.version);
        if !query_changed && !(index_changed && self.last_refresh.elapsed() > Duration::from_secs(1)) {
            if !self.query.is_empty() {
                ctx.request_repaint_after(Duration::from_secs(1));
            }
            return;
        }

        let r = search(&idx, &Query::parse(&self.query), LIMIT);
        let keep_id = self.selected.and_then(|i| self.results.get(i).copied());
        self.results = r.top;
        self.total = r.total;
        self.elapsed_ms = r.elapsed.as_secs_f64() * 1e3;
        self.searched = Some((self.query.clone(), idx.version));
        self.last_refresh = Instant::now();

        if query_changed {
            self.selected = (!self.results.is_empty()).then_some(0);
            self.scroll_to = Some(0);
        } else {
            // Live refresh: keep the same file selected if it's still there.
            self.selected = keep_id
                .and_then(|id| self.results.iter().position(|&r| r == id))
                .or_else(|| (!self.results.is_empty()).then_some(0));
        }
    }

    fn full_path(&self, id: u32) -> Option<String> {
        match &self.phase {
            Phase::Ready { index, .. } => Some(index.read().unwrap().path(id)),
            _ => None,
        }
    }

    fn run(&mut self, ctx: &egui::Context, action: Action, row: usize) {
        let Some(&id) = self.results.get(row) else { return };
        let Some(path) = self.full_path(id) else { return };
        match action {
            Action::Open => {
                if !platform::open(&path) {
                    self.toast("Couldn't open it. It may have been moved or deleted.");
                }
            }
            Action::Reveal => platform::reveal(&path),
            Action::CopyPath => {
                ctx.copy_text(path);
                self.toast("Path copied");
            }
            Action::CopyName => {
                let name = path.rsplit('\\').next().unwrap_or(&path).to_string();
                ctx.copy_text(name);
                self.toast("Name copied");
            }
        }
    }

    fn toast(&mut self, msg: &str) {
        self.toast = Some((msg.to_string(), Instant::now()));
    }

    fn handle_keys(&mut self, ctx: &egui::Context) {
        let n = self.results.len();
        let (down, up, pgdn, pgup, home, end, ctrl_enter, enter, esc, ctrl_c) = ctx.input_mut(|i| {
            (
                i.consume_key(Modifiers::NONE, Key::ArrowDown),
                i.consume_key(Modifiers::NONE, Key::ArrowUp),
                i.consume_key(Modifiers::NONE, Key::PageDown),
                i.consume_key(Modifiers::NONE, Key::PageUp),
                i.consume_key(Modifiers::CTRL, Key::Home),
                i.consume_key(Modifiers::CTRL, Key::End),
                i.consume_key(Modifiers::CTRL, Key::Enter),
                i.consume_key(Modifiers::NONE, Key::Enter),
                i.consume_key(Modifiers::NONE, Key::Escape),
                i.consume_key(Modifiers::CTRL | Modifiers::SHIFT, Key::C),
            )
        });
        if esc {
            if self.show_help {
                self.show_help = false;
            } else {
                self.query.clear();
            }
        }
        if n == 0 {
            return;
        }
        let cur = self.selected.unwrap_or(0) as isize;
        let delta: isize = if down { 1 } else if up { -1 } else if pgdn { 20 } else if pgup { -20 } else { 0 };
        let target = if home {
            Some(0)
        } else if end {
            Some(n - 1)
        } else if delta != 0 {
            Some((cur + delta).clamp(0, n as isize - 1) as usize)
        } else {
            None
        };
        if let Some(t) = target {
            self.selected = Some(t);
            self.scroll_to = Some(t);
        }
        if let Some(sel) = self.selected {
            if ctrl_enter {
                self.run(ctx, Action::Reveal, sel);
            } else if enter {
                self.run(ctx, Action::Open, sel);
            } else if ctrl_c {
                self.run(ctx, Action::CopyPath, sel);
            }
        }
    }

    fn search_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("🔍").size(20.0));
            let ready = matches!(self.phase, Phase::Ready { .. });
            let hint = if ready {
                "Search files and folders…   e.g.  invoice 2024   *.pdf   ext:jpg   !draft"
            } else {
                "Search will be ready when indexing finishes…"
            };
            let w = ui.available_width() - 40.0;
            let edit = TextEdit::singleline(&mut self.query)
                .hint_text(hint)
                .font(FontId::proportional(18.0))
                .desired_width(w)
                .margin(Margin::symmetric(10, 8));
            let resp = ui.add(edit);
            // Keep typing always going to the search box.
            if !resp.has_focus() && !self.show_help {
                resp.request_focus();
            }
            if ui.button(RichText::new("?").size(16.0)).on_hover_text("Search tips").clicked() {
                self.show_help = !self.show_help;
            }
        });
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        let mut restart = false;
        ui.horizontal(|ui| {
            // Left side: what just happened.
            if let Some((msg, at)) = &self.toast {
                if at.elapsed() < Duration::from_secs(2) {
                    ui.label(RichText::new(format!("✔ {msg}")).color(ACCENT));
                    ui.ctx().request_repaint_after(Duration::from_millis(250));
                } else {
                    self.toast = None;
                }
            } else if let Phase::Ready { .. } = self.phase
                && !self.query.is_empty()
            {
                let shown = if self.total > self.results.len() {
                    format!("  (showing the best {})", fmt_num(self.results.len()))
                } else {
                    String::new()
                };
                ui.label(format!("{} results in {:.1} ms{shown}", fmt_num(self.total), self.elapsed_ms));
            }

            // Right side: index status.
            let is_admin = self.is_admin;
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| match &self.phase {
                Phase::Indexing { progress, .. } => {
                    if !is_admin && admin_button(ui) {
                        restart = true;
                    }
                    ui.label(format!("Indexing… {} items", fmt_num(progress.load(Ordering::Relaxed))));
                    ui.spinner();
                }
                Phase::Ready { index, drives, needs_admin, took } => {
                    if (*needs_admin || !is_admin) && admin_button(ui) {
                        restart = true;
                    }
                    let live = drives.iter().any(|d| d.live);
                    if live {
                        ui.label(RichText::new("● Live").color(Color32::from_rgb(22, 163, 74)))
                            .on_hover_text("New, renamed and deleted files appear instantly.");
                    }
                    let count = index.read().unwrap().len();
                    let details: String = drives
                        .iter()
                        .map(|d| {
                            let mode = if d.fast { "fast NTFS mode" } else { "folder scan" };
                            format!("{}  {} items in {:.1}s ({mode})", d.root, fmt_num(d.count), d.secs)
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    ui.label(format!("{} items indexed in {:.1}s", fmt_num(count), took))
                        .on_hover_text(details);
                }
            });
        });
        if restart && platform::restart_as_admin() {
            std::process::exit(0);
        }
    }

    fn empty_state(&self, ui: &mut egui::Ui) {
        ui.add_space(ui.available_height() * 0.28);
        ui.vertical_centered(|ui| match &self.phase {
            Phase::Indexing { progress, .. } => {
                ui.add(egui::Spinner::new().size(36.0));
                ui.add_space(12.0);
                ui.label(RichText::new("Building the index…").size(20.0));
                ui.label(format!("{} files and folders so far", fmt_num(progress.load(Ordering::Relaxed))));
            }
            Phase::Ready { index, .. } => {
                if self.query.trim().is_empty() {
                    let n = index.read().unwrap().len();
                    ui.label(RichText::new(format!("Type to search {} files and folders", fmt_num(n))).size(20.0));
                    ui.add_space(6.0);
                    ui.label(RichText::new("Enter opens  ·  Ctrl+Enter shows in Explorer  ·  ↑ ↓ to move  ·  right-click for more").weak());
                } else {
                    ui.label(RichText::new(format!("No results for “{}”", self.query.trim())).size(20.0));
                    ui.label(RichText::new("Try fewer words, or check the search tips (?)").weak());
                }
            }
        });
    }

    fn results_table(&mut self, ui: &mut egui::Ui) {
        let Phase::Ready { index, .. } = &self.phase else { return };
        let index = index.clone();
        let idx = index.read().unwrap();
        let results = &self.results;
        let selected = self.selected;
        let mut clicked: Option<usize> = None;
        let mut action: Option<(Action, usize)> = None;

        let mut table = TableBuilder::new(ui)
            .striped(true)
            .resizable(true)
            .sense(Sense::click())
            .cell_layout(Layout::left_to_right(Align::Center))
            .column(Column::initial(340.0).at_least(140.0).clip(true))
            .column(Column::remainder().at_least(160.0).clip(true))
            .column(Column::initial(110.0).at_least(70.0).clip(true))
            .min_scrolled_height(0.0);
        if let Some(r) = self.scroll_to.take() {
            table = table.scroll_to_row(r, None);
        }

        table
            .header(26.0, |mut h| {
                h.col(|ui| { ui.strong("Name"); });
                h.col(|ui| { ui.strong("Folder"); });
                h.col(|ui| { ui.strong("Type"); });
            })
            .body(|body| {
                body.rows(ROW_HEIGHT, results.len(), |mut row| {
                    let i = row.index();
                    let id = results[i];
                    let e = idx.entries[id as usize];
                    let name = idx.name(id);
                    row.set_selected(selected == Some(i));

                    row.col(|ui| {
                        let icon = if e.is_dir() { "📁" } else { "🗋" };
                        ui.add(egui::Label::new(format!("{icon}  {name}")).truncate().selectable(false));
                    });
                    row.col(|ui| {
                        let folder = if e.parent == NO_PARENT {
                            format!("{}\\", idx.roots.get(e.vol as usize).map(String::as_str).unwrap_or(""))
                        } else {
                            idx.path(e.parent)
                        };
                        ui.add(egui::Label::new(RichText::new(folder).weak()).truncate().selectable(false));
                    });
                    row.col(|ui| {
                        ui.add(egui::Label::new(RichText::new(kind(name, e.is_dir())).weak())
                            .truncate().selectable(false));
                    });

                    let resp = row.response();
                    if resp.clicked() {
                        clicked = Some(i);
                    }
                    if resp.double_clicked() {
                        action = Some((Action::Open, i));
                    }
                    resp.context_menu(|ui| {
                        clicked = Some(i);
                        let items = [
                            ("Open", Action::Open),
                            ("Show in File Explorer", Action::Reveal),
                            ("Copy full path", Action::CopyPath),
                            ("Copy name", Action::CopyName),
                        ];
                        for (label, a) in items {
                            if ui.button(label).clicked() {
                                action = Some((a, i));
                                ui.close();
                            }
                        }
                    });
                });
            });
        drop(idx);

        if let Some(i) = clicked {
            self.selected = Some(i);
        }
        if let Some((a, i)) = action {
            self.run(ui.ctx(), a, i);
        }
    }

    fn help_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_help;
        egui::Window::new("Search tips")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::RIGHT_TOP, [-12.0, 60.0])
            .show(ctx, |ui| {
                egui::Grid::new("tips").num_columns(2).spacing([24.0, 8.0]).show(ui, |ui| {
                    let tips = [
                        ("report 2024", "names containing both words, any order"),
                        ("\"annual report\"", "an exact phrase"),
                        ("!draft", "leave out names containing “draft”"),
                        ("*.pdf   rep?rt*", "wildcards: * any text, ? one character"),
                        ("ext:pdf;docx", "only these file types"),
                        ("file:   folder:", "only files / only folders"),
                    ];
                    for (q, what) in tips {
                        ui.monospace(q);
                        ui.label(what);
                        ui.end_row();
                    }
                });
                ui.separator();
                egui::Grid::new("keys").num_columns(2).spacing([24.0, 6.0]).show(ui, |ui| {
                    for (k, what) in [
                        ("Enter / double-click", "open"),
                        ("Ctrl+Enter", "show in File Explorer"),
                        ("Ctrl+Shift+C", "copy full path"),
                        ("↑ ↓  PgUp PgDn", "move through results"),
                        ("Esc", "clear the search"),
                    ] {
                        ui.strong(k);
                        ui.label(what);
                        ui.end_row();
                    }
                });
            });
        self.show_help = open;
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_indexing(&ctx);
        self.handle_keys(&ctx);
        self.maybe_search(&ctx);

        let bar = egui::Frame::new().inner_margin(Margin::symmetric(14, 10)).fill(ui.visuals().panel_fill);
        egui::Panel::top("search").frame(bar).show(ui, |ui| self.search_bar(ui));
        let status = egui::Frame::new().inner_margin(Margin::symmetric(14, 6)).fill(ui.visuals().panel_fill);
        egui::Panel::bottom("status").frame(status).show(ui, |ui| self.status_bar(ui));
        egui::CentralPanel::default().show(ui, |ui| {
            if self.results.is_empty() || self.query.trim().is_empty() {
                self.empty_state(ui);
            } else {
                self.results_table(ui);
            }
        });
        if self.show_help {
            self.help_window(&ctx);
        }
    }
}

fn admin_button(ui: &mut egui::Ui) -> bool {
    ui.button(RichText::new("⚡ Run as administrator").color(ACCENT))
        .on_hover_text(
            "Administrator rights let FastFind read each drive's file table directly:\n\
             indexing takes seconds and results update live as files change.",
        )
        .clicked()
}

/// "Folder", or the file's extension, e.g. "PDF file".
fn kind(name: &str, is_dir: bool) -> String {
    if is_dir {
        return "Folder".into();
    }
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() && ext.len() <= 8 => {
            format!("{} file", ext.to_uppercase())
        }
        _ => "File".into(),
    }
}

fn fmt_num(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}
