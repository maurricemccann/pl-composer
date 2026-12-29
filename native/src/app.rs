//! The program.
//!
//! What makes this worth building as software rather than a page: the render button.
//! The web board emits a spec and stops there, because a Cloudflare Worker cannot invoke
//! ffmpeg or Blender on this machine. Here the same emitter's output goes straight to
//! `compose_render.py` and the log streams back into the window. Score, render, watch —
//! one surface.
//!
//! Layout follows the board it replaces: the library on the left, the graph in the
//! middle as the dark ink well §11 asks for, the spec and the render log on the right.

use crate::board::{self, Card};
use crate::pictures::{self, Pictures};
use crate::bridge::{canvas_of, snarl_of, terminal_count};
use crate::emit::{emit_spec, stamp_now};
use crate::graph::{canvas_for, kind_spec, to_graph_nodes, GNodeData, NodeKind, NODE_GROUPS};
use crate::types::{
    transition_why, Asset, Manifest, Piece, Shot, SOCKET_TYPES, TRANSITIONS,
    TRANSITION_SECONDS,
};
use crate::viewer::PlViewer;
use egui_snarl::{
    ui::{SnarlStyle, SnarlWidget},
    Snarl,
};
use serde_json::Map;
use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};

const DEFAULT_MANIFEST: &str = r"C:\dev\OpenMontage\projects\pl-curves\manifest.json";
const DEFAULT_RENDERER: &str = r"C:\dev\OpenMontage\projects\pl-curves\compose_render.py";
// Bare `python` on this machine resolves to miniforge, but naming the interpreter
// explicitly means a PATH change cannot silently send the render to a different one.
const DEFAULT_PYTHON: &str = r"C:\Users\maurr\miniforge3\python.exe";
// The render board's files (same defaults as the web board's app/api/board/route.ts).
const DEFAULT_JOBS: &str = r"C:\dev\pl-tracers-hf\composer-jobs";
const DEFAULT_QUEUE: &str = r"C:\Users\maurr\PSYCHED LUXURIES\_Jarvis\render-queue.json";
const BOARD_PULL_SECS: u64 = 10;
const DEFAULT_POSTERS: &str = r"C:\dev\pl-curves-gallery\public\cinematic-poster";
const UV: egui::Rect = egui::Rect { min: egui::pos2(0.0, 0.0), max: egui::pos2(1.0, 1.0) };

fn full_path(p: &str) -> String {
    std::fs::canonicalize(p).map(|f| f.to_string_lossy().trim_start_matches(r"\\?\").to_string()).unwrap_or_else(|_| p.to_string())
}

/// What a card looks like right now: the filed clip's poster, else the newest drawn frame, else his finished drawing.
fn card_picture(pics: &mut Pictures, ctx: &egui::Context, c: &Card) -> Option<egui::TextureHandle> {
    if let Some(file) = &c.file {
        // A traced clip opens on an empty ground, so its poster says little: the clip's last frame is the piece.
        let clip = std::path::Path::new(DEFAULT_POSTERS).with_file_name("cinematic").join(file);
        if let Some(t) = pics.clip_end(ctx, &format!("card:{}:end", c.id), clip) {
            return Some(t);
        }
        let poster = std::path::Path::new(DEFAULT_POSTERS).join(file).with_extension("jpg");
        if let Some(t) = pics.file(ctx, &format!("card:{}:poster", c.id), poster) {
            return Some(t);
        }
    }
    let drawn = c.progress.as_deref().and_then(|p| p.split('/').next()?.parse::<u32>().ok()).unwrap_or(0);
    if drawn > 0 {
        // one picture per 100 frames: a render shows itself moving without decoding every frame
        let step = (drawn / 100 * 100).max(1);
        let frame = std::path::Path::new(DEFAULT_JOBS).join("out").join(&c.id).join(format!("f{step:05}.jpg"));
        let got = pics.file(ctx, &format!("card:{}:f{step}", c.id), frame);
        if let Some(t) = got.or_else(|| pics.loaded(&format!("card:{}:f{}", c.id, step.saturating_sub(100).max(1)))) {
            return Some(t);
        }
    }
    let dir = std::path::Path::new(c.path.as_deref()?);
    let art = ["last.png", "art.png"].iter().map(|f| dir.join(f)).find(|f| f.is_file())?;
    pics.file(ctx, &format!("card:{}:path", c.id), art)
}

/// Where the app remembers the last piece it had open, so one click lands back in the work.
fn last_piece_file() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("PL Composer").join("last-piece.txt"))
}

/// Cormorant Garamond, the house display face (`pl-os` `--font-display`). Packaged as a
/// variable font under the plain name "Cormorant" — its own name table confirms it IS
/// Cormorant Garamond (`CormorantGaramond-Regular`/`-Medium`/…), just not split into
/// per-weight static files. No new download: already vendored for `pl-curves`.
const DISPLAY_FONT: &[u8] = include_bytes!("../assets/fonts/Cormorant-Regular.ttf");
const DISPLAY_FAMILY: &str = "display";

// pl-os/app/globals.css — the inner-tongue palette this app conforms to rather than
// inventing its own (Two-Tongue Design Standard: internal tools follow pl-os).
const BG: egui::Color32 = egui::Color32::from_rgb(0xfa, 0xf7, 0xf0);
const SURFACE: egui::Color32 = egui::Color32::from_rgb(0xfd, 0xf9, 0xf1);
const SURFACE_2: egui::Color32 = egui::Color32::from_rgb(0xf5, 0xef, 0xe2);
const GOLD: egui::Color32 = egui::Color32::from_rgb(0xc9, 0xa8, 0x4c);
const GOLD_DIM: egui::Color32 = egui::Color32::from_rgb(0x8a, 0x72, 0x35);
const LINE: egui::Color32 = egui::Color32::from_rgba_premultiplied(0xa0, 0x8c, 0x6e, 56);

/// Installs the house look. Called once at startup — an internal tool reuses pl-os's
/// icon (`main.rs`) and typography/palette rather than shipping stock egui gray.
fn install_house_look(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts
        .font_data
        .insert(DISPLAY_FAMILY.into(), egui::FontData::from_static(DISPLAY_FONT).into());
    // A dedicated family, opt-in per widget — body text and controls stay on egui's
    // bundled default rather than reflowing the whole app onto a display serif.
    fonts
        .families
        .entry(egui::FontFamily::Name(DISPLAY_FAMILY.into()))
        .or_default()
        .insert(0, DISPLAY_FAMILY.into());
    ctx.set_fonts(fonts);

    let mut v = egui::Visuals::light();
    // Deliberately NOT `override_text_color`: that forces one colour everywhere,
    // including inside the dark ink well (§11) where it read as near-invisible dark
    // ink on dark ink. `Visuals::light()`'s own per-widget text colour is already dark
    // enough on the cream chrome; the canvas gets its own explicit NODE_TEXT in viewer.rs.
    v.panel_fill = BG;
    v.window_fill = SURFACE;
    v.extreme_bg_color = SURFACE_2; // text-edit / scroll-area wells
    v.faint_bg_color = SURFACE_2;
    v.widgets.noninteractive.bg_fill = SURFACE;
    v.widgets.noninteractive.bg_stroke.color = LINE;
    v.widgets.inactive.bg_fill = SURFACE_2;
    v.widgets.inactive.bg_stroke.color = LINE;
    v.widgets.hovered.bg_fill = SURFACE_2;
    v.widgets.hovered.bg_stroke.color = GOLD;
    v.widgets.active.bg_fill = GOLD.linear_multiply(0.22);
    v.widgets.active.bg_stroke.color = GOLD;
    v.selection.bg_fill = GOLD.linear_multiply(0.35);
    v.selection.stroke.color = GOLD_DIM;
    v.hyperlink_color = GOLD_DIM;
    ctx.set_visuals(v);
}

/// `"dissolve 0.5"` → `("dissolve", 0.5)`. A bare name takes the house default, and
/// anything unparseable reads as a cut rather than throwing in the middle of a frame.
fn split_transition(t: Option<&str>) -> (String, f64) {
    let Some(t) = t else { return ("cut".into(), TRANSITION_SECONDS) };
    let mut parts = t.split_whitespace();
    let name = parts.next().unwrap_or("cut").to_string();
    let secs = parts.next().and_then(|s| s.parse().ok()).unwrap_or(TRANSITION_SECONDS);
    (name, secs)
}

pub struct App {
    piece: Piece,
    piece_path: String,
    manifest_path: String,
    renderer_path: String,
    python_path: String,

    assets: Vec<Asset>,
    by_id: HashMap<String, Asset>,
    filter: String,
    kind_filter: Option<String>,

    shot_idx: Option<usize>,
    snarl: Snarl<GNodeData>,
    refusal: Option<String>,

    spec: String,
    log: Vec<String>,
    rx: Option<Receiver<String>>,
    rendering: bool,
    status: String,

    show_board: bool,
    pics: Pictures,
    cards: Vec<Card>,
    board_err: Option<String>,
    board_pulled: Option<std::time::Instant>,
}

impl Default for App {
    fn default() -> Self {
        App {
            piece: Piece::default(),
            piece_path: String::new(),
            manifest_path: DEFAULT_MANIFEST.into(),
            renderer_path: DEFAULT_RENDERER.into(),
            python_path: DEFAULT_PYTHON.into(),
            assets: Vec::new(),
            by_id: HashMap::new(),
            filter: String::new(),
            kind_filter: None,
            shot_idx: None,
            snarl: Snarl::new(),
            refusal: None,
            spec: String::new(),
            log: Vec::new(),
            rx: None,
            rendering: false,
            status: String::new(),
            show_board: true,
            pics: Pictures::default(),
            cards: Vec::new(),
            board_err: None,
            board_pulled: None,
        }
    }
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        install_house_look(&cc.egui_ctx);
        let mut app = App::default();
        app.load_manifest();
        // Open on the last piece. A missing or moved file is not an error worth a red line at launch.
        if let Some(last) = last_piece_file().and_then(|f| std::fs::read_to_string(f).ok()) {
            let last = last.trim().to_string();
            if std::path::Path::new(&last).is_file() {
                app.piece_path = last;
                app.load_piece();
            }
        }
        // shortcut: lets a picture be taken of the nodes with no click; remove when the app has a screen test harness
        if std::env::var("PL_COMPOSER_VIEW").as_deref() == Ok("nodes") {
            app.show_board = false;
        }
        app
    }

    /* ───────────────────────── io ───────────────────────── */

    fn load_manifest(&mut self) {
        match std::fs::read_to_string(&self.manifest_path)
            .map_err(|e| e.to_string())
            .and_then(|raw| serde_json::from_str::<Manifest>(&raw).map_err(|e| e.to_string()))
        {
            Ok(m) => {
                self.assets = m.assets;
                self.pics.load_thumbs(&self.manifest_path);
                self.by_id = self.assets.iter().map(|a| (a.id.clone(), a.clone())).collect();
                self.status = format!("library: {} assets", self.assets.len());
            }
            Err(e) => {
                // Fail loud. An empty library that says nothing looks like an empty
                // library, and the founder would go looking in the wrong place.
                self.assets.clear();
                self.by_id.clear();
                self.status = format!("could not read manifest: {e}");
            }
        }
    }

    fn load_piece(&mut self) {
        if self.piece_path.trim().is_empty() {
            self.status = "no piece open yet — type a path or start a new one".into();
            return;
        }
        match std::fs::read_to_string(&self.piece_path)
            .map_err(|e| e.to_string())
            .and_then(|raw| serde_json::from_str::<Piece>(&raw).map_err(|e| e.to_string()))
        {
            Ok(p) => {
                self.piece = p;
                self.shot_idx = None;
                self.snarl = Snarl::new();
                self.open_shot(0);
                self.status = format!("{}: {} shots", self.piece.piece, self.piece.shots.len());
                self.remember_piece();
            }
            Err(e) => self.status = format!("could not read piece: {e}"),
        }
    }

    fn save_piece(&mut self) {
        self.commit_shot();
        if self.piece_path.trim().is_empty() {
            self.piece_path = format!("{}.piece.json", self.piece.piece);
        }
        match serde_json::to_string_pretty(&self.piece)
            .map_err(|e| e.to_string())
            .and_then(|s| std::fs::write(&self.piece_path, s).map_err(|e| e.to_string()))
        {
            Ok(()) => {
                self.status = format!("saved {}", self.piece_path);
                self.remember_piece();
            }
            Err(e) => self.status = format!("save failed: {e}"),
        }
    }

    fn remember_piece(&self) {
        let Some(f) = last_piece_file() else { return };
        let full = full_path(&self.piece_path);
        if let Some(dir) = f.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(f, full);
    }

    /* ───────────────────────── the render board ───────────────────────── */

    fn pull_board(&mut self) {
        match board::read_cards(std::path::Path::new(DEFAULT_JOBS), std::path::Path::new(DEFAULT_QUEUE)) {
            Ok(c) => {
                self.cards = c;
                self.board_err = None;
            }
            Err(e) => self.board_err = Some(e),
        }
        self.board_pulled = Some(std::time::Instant::now());
    }

    /// The open shot becomes one card: a job file the house's loop renders, mixes and files to /curate.
    fn send_card(&mut self) {
        self.commit_shot();
        // Saved first: the card remembers this file so it can open its own nodes later, and the file must hold what was sent.
        self.save_piece();
        let Some(shot) = self.shot_idx.and_then(|i| self.piece.shots.get(i)) else {
            self.status = "open a shot first".into();
            return;
        };
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
        let from = serde_json::json!({ "piece_file": full_path(&self.piece_path), "shot": shot.id });
        let made = board::job_for(&self.piece, shot, &self.by_id, now).map(|mut job| {
            job["composer"] = from;
            job
        });
        match made.and_then(|job| board::write_job(std::path::Path::new(DEFAULT_JOBS), &job)) {
            Ok(id) => {
                self.status = format!("card sent: {id}");
                self.show_board = true;
                self.pull_board();
            }
            Err(e) => self.status = format!("the card was not made: {e}"),
        }
    }

    fn board_ui(&mut self, ui: &mut egui::Ui, text: egui::Color32) {
        let red = egui::Color32::from_rgb(0xe0, 0x5a, 0x48);
        let ctx = ui.ctx().clone();
        // what he clicked, acted on after the lanes are drawn (the lanes borrow the cards)
        let mut play: Option<PathBuf> = None;
        let mut open: Option<(String, Option<String>)> = None;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            let n = self.cards.len();
            ui.colored_label(text.gamma_multiply(0.7), format!("{n} card{} · the house moves them; you rule on /curate", if n == 1 { "" } else { "s" }));
            match (&self.board_err, self.board_pulled) {
                (Some(e), _) => { ui.colored_label(red, e); }
                (None, Some(t)) => { ui.colored_label(text.gamma_multiply(0.5), format!("read {}s ago", t.elapsed().as_secs())); }
                _ => {}
            }
        });
        ui.add_space(6.0);
        ui.columns(board::LANES.len(), |cols| {
            for (col, (lane, label, why)) in cols.iter_mut().zip(board::LANES) {
                let in_lane: Vec<&Card> = self.cards.iter().filter(|c| c.lane == lane).collect();
                col.horizontal(|ui| {
                    ui.label(egui::RichText::new(label).family(egui::FontFamily::Name(DISPLAY_FAMILY.into())).size(18.0).color(if lane == "failed" && !in_lane.is_empty() { red } else { GOLD })).on_hover_text(why);
                    ui.colored_label(text.gamma_multiply(0.5), in_lane.len().to_string());
                });
                egui::containers::ScrollArea::vertical().id_salt(lane).show(col, |ui| {
                    for c in in_lane {
                        egui::Frame::new().stroke(egui::Stroke::new(1.0, if lane == "failed" { red } else { GOLD_DIM })).corner_radius(4.0).inner_margin(6.0).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            if let Some(t) = card_picture(&mut self.pics, &ctx, c) {
                                let clip = match &c.file {
                                    Some(f) => Some(std::path::Path::new(DEFAULT_POSTERS).with_file_name("cinematic").join(f)),
                                    None => c.clip.as_ref().map(PathBuf::from),
                                }
                                .filter(|f| f.is_file());
                                let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 200.0), if clip.is_some() { egui::Sense::click() } else { egui::Sense::hover() });
                                ui.painter().image(t.id(), pictures::fit(&t, rect), UV, egui::Color32::WHITE);
                                if let Some(clip) = clip {
                                    if resp.hovered() {
                                        ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, "▶", egui::FontId::proportional(42.0), GOLD);
                                    }
                                    if resp.on_hover_text("play the clip").clicked() {
                                        play = Some(clip);
                                    }
                                }
                            }
                            ui.colored_label(text, format!("{} · {}", c.piece, c.shot)).on_hover_text(&c.id);
                            let bed = c.bed.as_deref().and_then(|b| std::path::Path::new(b).file_stem()).map(|b| format!(" + {}", b.to_string_lossy())).unwrap_or_default();
                            ui.colored_label(text.gamma_multiply(0.7), format!("{}{}", c.look, bed));
                            if let (Some(p), "rendering") = (&c.progress, lane) {
                                ui.colored_label(text, p);
                            }
                            if let Some(f) = &c.file {
                                ui.hyperlink_to(f.trim_start_matches("pl-short-his-"), "https://pl-curve-library.psychedluxuries.workers.dev/curate").on_hover_text("opens Curate, where you rule on it");
                            }
                            if let Some(v) = &c.taste {
                                ui.colored_label(GOLD, v).on_hover_text("your mark on Curate");
                            }
                            if let Some(f) = c.piece_file.as_ref().filter(|f| std::path::Path::new(f).is_file()) {
                                if ui.small_button("nodes").on_hover_text("open the nodes that made this card").clicked() {
                                    open = Some((f.clone(), c.shot_id.clone()));
                                }
                            }
                            if let Some(n) = &c.note {
                                ui.colored_label(red, n.chars().take(80).collect::<String>()).on_hover_text(n);
                            }
                            // the sent time: always UTC with a Z. The watcher's own `at` is local with no zone, so an age from it would be hours off.
                            let when = c.created.as_str();
                            ui.colored_label(text.gamma_multiply(0.5), board::age(when, now).map(|a| format!("sent {a}")).unwrap_or_else(|| when.to_string())).on_hover_text(format!("{when} (UTC)"));
                        });
                        ui.add_space(4.0);
                    }
                });
            }
        });
        if let Some(clip) = play {
            // the clip in his own player: no video decoder is built into this app
            let mut cmd = std::process::Command::new("cmd");
            cmd.args(["/C", "start", ""]).arg(&clip);
            #[cfg(windows)]
            std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0000);
            if let Err(e) = cmd.spawn() {
                self.status = format!("could not play {}: {e}", clip.display());
            }
        }
        if let Some((file, shot)) = open {
            self.piece_path = file;
            self.load_piece();
            if let Some(i) = shot.and_then(|id| self.piece.shots.iter().position(|s| s.id == id)) {
                self.shot_idx = None;
                self.open_shot(i);
            }
            self.show_board = false;
        }
    }

    /* ───────────────────────── shots ───────────────────────── */

    /// Write the live canvas back onto the shot it belongs to. Called before anything
    /// that changes which shot is open, so an edit can never be lost by clicking away.
    fn commit_shot(&mut self) {
        let Some(i) = self.shot_idx else { return };
        let (nodes, edges, _) = canvas_of(&self.snarl);
        let graph = to_graph_nodes(&nodes, &edges);
        if let Some(s) = self.piece.shots.get_mut(i) {
            s.nodes = Some(graph);
        }
    }

    fn open_shot(&mut self, i: usize) {
        if self.shot_idx == Some(i) {
            return;
        }
        self.commit_shot();
        if let Some(shot) = self.piece.shots.get(i) {
            let (nodes, edges) = canvas_for(shot, &self.by_id);
            self.snarl = snarl_of(&nodes, &edges);
            self.shot_idx = Some(i);
            self.refusal = None;
        }
    }

    fn add_source_node(&mut self, asset: &Asset) {
        if self.shot_idx.is_none() {
            self.status = "open a shot first".into();
            return;
        }
        // The shot's source list and the canvas are two views of one fact — keep them
        // together, or the spine card and the graph disagree about what a shot draws on.
        if let Some(i) = self.shot_idx {
            if let Some(s) = self.piece.shots.get_mut(i) {
                if !s.source_ids.contains(&asset.id) {
                    s.source_ids.push(asset.id.clone());
                }
            }
        }
        self.snarl.insert_node(
            egui::pos2(24.0, 24.0),
            GNodeData {
                kind: NodeKind::Source,
                asset_id: Some(asset.id.clone()),
                muted: false,
                out: None,
                args: Map::new(),
            },
        );
        self.status = format!("added {}", asset.name);
    }

    /* ───────────────────────── spec + render ───────────────────────── */

    fn build_spec(&mut self) {
        self.commit_shot();
        self.spec = emit_spec(&self.piece, &self.assets, &stamp_now());
        self.status = format!("spec: {} chars", self.spec.chars().count());
    }

    fn spec_path(&self) -> PathBuf {
        std::env::temp_dir().join(format!("{}.spec.md", self.piece.piece))
    }

    fn render(&mut self) {
        if self.rendering {
            return;
        }
        self.build_spec();
        let path = self.spec_path();
        if let Err(e) = std::fs::write(&path, &self.spec) {
            self.status = format!("could not write spec: {e}");
            return;
        }

        let (tx, rx) = channel::<String>();
        let py = self.python_path.clone();
        let script = self.renderer_path.clone();
        let spec = path.to_string_lossy().to_string();

        self.log.clear();
        self.log.push(format!("$ {py} {script} {spec}"));
        self.rx = Some(rx);
        self.rendering = true;

        std::thread::spawn(move || {
            use std::process::{Command, Stdio};
            let child = Command::new(&py)
                .arg(&script)
                .arg(&spec)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn();

            let mut child = match child {
                Ok(c) => c,
                Err(e) => {
                    // The renderer not starting is the failure most likely to be
                    // misread as "it rendered nothing", so it says so in the log.
                    let _ = tx.send(format!("!! could not start the renderer: {e}"));
                    let _ = tx.send("__done__".into());
                    return;
                }
            };

            if let Some(out) = child.stdout.take() {
                for line in BufReader::new(out).lines().map_while(Result::ok) {
                    if tx.send(line).is_err() {
                        return;
                    }
                }
            }
            if let Some(err) = child.stderr.take() {
                for line in BufReader::new(err).lines().map_while(Result::ok) {
                    if tx.send(format!("stderr: {line}")).is_err() {
                        return;
                    }
                }
            }
            match child.wait() {
                // Never claim success the exit code did not confirm — the status line
                // carries the observation, not an assumption about it.
                Ok(st) if st.success() => { let _ = tx.send("-- renderer exited 0".into()); }
                Ok(st) => { let _ = tx.send(format!("!! renderer exited {}", st.code().unwrap_or(-1))); }
                Err(e) => { let _ = tx.send(format!("!! renderer did not finish: {e}")); }
            }
            let _ = tx.send("__done__".into());
        });
    }

    fn pump_log(&mut self) {
        let mut done = false;
        if let Some(rx) = &self.rx {
            while let Ok(line) = rx.try_recv() {
                if line == "__done__" {
                    done = true;
                } else {
                    self.log.push(line);
                }
            }
        }
        if done {
            self.rendering = false;
            self.rx = None;
            self.status = self
                .log
                .last()
                .cloned()
                .unwrap_or_else(|| "render finished".into());
        }
    }
}

impl eframe::App for App {
    // eframe 0.36 hands the app a `Ui` rather than a `Context`, so every panel here uses
    // the `show(ui, …)` form. Checked against the installed trait, not remembered.
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.pump_log();
        if self.show_board {
            // The house moves cards while this window sits open: re-read on a slow tick so a card walks the lanes by itself.
            if self.board_pulled.map_or(true, |t| t.elapsed().as_secs() >= BOARD_PULL_SECS) {
                self.pull_board();
            }
            ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
        }
        if self.rendering {
            // The render runs on its own thread; without this the log would only advance
            // when the founder happened to move the mouse.
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(120));
        }

        egui::containers::Panel::top("top").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("PL Composer")
                        .family(egui::FontFamily::Name(DISPLAY_FAMILY.into()))
                        .size(22.0)
                        .color(GOLD_DIM),
                );
                ui.separator();
                ui.label("piece");
                ui.add(
                    egui::TextEdit::singleline(&mut self.piece.piece)
                        .desired_width(160.0)
                        .font(egui::FontSelection::FontId(egui::FontId::new(
                            17.0,
                            egui::FontFamily::Name(DISPLAY_FAMILY.into()),
                        ))),
                );
                ui.label("fps");
                ui.add(egui::DragValue::new(&mut self.piece.fps).range(1.0..=120.0));
                ui.label("res");
                ui.add(egui::TextEdit::singleline(&mut self.piece.resolution).desired_width(100.0));
                ui.separator();
                // The piece-wide default. Absent means every boundary is a cut and the
                // renderer stream-copies the join instead of re-encoding.
                ui.label("cuts");
                let (mut pname, mut psecs) = split_transition(self.piece.transition.as_deref());
                let none = self.piece.transition.is_none();
                let mut pchanged = false;
                egui::ComboBox::from_id_salt("piece-trans")
                    .selected_text(if none { "cut".to_string() } else { pname.clone() })
                    .show_ui(ui, |ui| {
                        for t in TRANSITIONS {
                            let sel = if none { t == "cut" } else { pname == t };
                            if ui.selectable_label(sel, t).on_hover_text(transition_why(t)).clicked() {
                                pname = t.to_string();
                                pchanged = true;
                            }
                        }
                    });
                if !none && pname != "cut" {
                    if ui
                        .add(egui::DragValue::new(&mut psecs).range(0.05..=3.0).speed(0.05).suffix("s"))
                        .changed()
                    {
                        pchanged = true;
                    }
                }
                if pchanged {
                    self.piece.transition = if pname == "cut" {
                        None
                    } else {
                        Some(format!("{pname} {psecs:.2}"))
                    };
                }
                ui.separator();
                ui.label(format!("{:.1}s total", self.piece.duration()));
            });
            ui.horizontal(|ui| {
                ui.label("file");
                ui.add(egui::TextEdit::singleline(&mut self.piece_path).desired_width(360.0));
                if ui.button("open").clicked() {
                    self.load_piece();
                }
                if ui.button("save").clicked() {
                    self.save_piece();
                }
                ui.separator();
                if ui.button("build spec").clicked() {
                    self.build_spec();
                }
                let can_render = !self.rendering && !self.piece.shots.is_empty();
                if ui
                    .add_enabled(can_render, egui::Button::new(if self.rendering { "rendering…" } else { "render" }))
                    .clicked()
                {
                    self.render();
                }
                ui.separator();
                if ui
                    .add_enabled(self.shot_idx.is_some(), egui::Button::new("send card"))
                    .on_hover_text("This shot becomes one card: the house renders it, puts the bed on and files it to /curate.")
                    .clicked()
                {
                    self.send_card();
                }
                for (label, on, why) in [("board", true, "Every card and the lane it is in."), ("nodes", false, "The nodes that make this shot's card.")] {
                    if ui.selectable_label(self.show_board == on, label).on_hover_text(why).clicked() {
                        self.show_board = on;
                        if on {
                            self.pull_board();
                        }
                    }
                }
            });
        });

        egui::containers::Panel::bottom("status").show(ui, |ui| {
            ui.horizontal(|ui| {
                if let Some(r) = &self.refusal {
                    ui.colored_label(egui::Color32::from_rgb(0xc0, 0x39, 0x2b), format!("refused: {r}"));
                } else {
                    ui.label(&self.status);
                }
            });
        });

        /* ───────── library ───────── */
        if !self.show_board {
        egui::containers::Panel::left("library").default_size(280.0).show(ui, |ui| {
            ui.heading("library");
            ui.add(egui::TextEdit::singleline(&mut self.filter).hint_text("filter").desired_width(240.0));
            ui.horizontal_wrapped(|ui| {
                for k in ["media", "curve", "audio", "model", "path"] {
                    let on = self.kind_filter.as_deref() == Some(k);
                    if ui.selectable_label(on, k).clicked() {
                        self.kind_filter = if on { None } else { Some(k.into()) };
                    }
                }
            });

            let needle = self.filter.to_lowercase();
            let matching: Vec<Asset> = self
                .assets
                .iter()
                .filter(|a| self.kind_filter.as_deref().map_or(true, |k| a.kind == k))
                .filter(|a| needle.is_empty() || a.name.to_lowercase().contains(&needle))
                .take(400)
                .cloned()
                .collect();
            ui.label(format!("{} shown", matching.len()));
            ui.separator();

            egui::containers::ScrollArea::vertical().max_height(ui.available_height() - 60.0).show(ui, |ui| {
                // Tiles, not rows: he picks an element by what it looks like. Only tiles on screen ask for their picture.
                let ctx = ui.ctx().clone();
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
                    for a in &matching {
                        let (rect, resp) = ui.allocate_exact_size(egui::vec2(126.0, 146.0), egui::Sense::click());
                        if ui.is_rect_visible(rect) {
                            let frame = egui::Rect::from_min_size(rect.min, egui::vec2(126.0, 126.0));
                            ui.painter().rect_filled(frame, 4.0, WELL);
                            match self.pics.asset(&ctx, a) {
                                Some(t) => {
                                    ui.painter().image(t.id(), pictures::fit(&t, frame.shrink(2.0)), UV, egui::Color32::WHITE);
                                }
                                None => {
                                    ui.painter().text(frame.center(), egui::Align2::CENTER_CENTER, &a.kind, egui::FontId::proportional(13.0), GOLD_DIM);
                                }
                            }
                            if resp.hovered() {
                                ui.painter().rect_stroke(frame, 4.0, egui::Stroke::new(1.5, GOLD), egui::StrokeKind::Inside);
                            }
                            // The end of a name is the part that differs ("...music-20261102cs-00"), so that is the part kept.
                            let n = a.name.chars().count();
                            let short = if n > 20 { format!("…{}", a.name.chars().skip(n - 19).collect::<String>()) } else { a.name.clone() };
                            ui.painter().text(egui::pos2(rect.center().x, rect.max.y), egui::Align2::CENTER_BOTTOM, short, egui::FontId::proportional(11.0), ui.visuals().text_color());
                        }
                        let dur = a.duration.map(|d| format!("  {d:.1}s")).unwrap_or_default();
                        if resp.on_hover_text(format!("{}{}", a.name, dur)).on_hover_text(&a.path).clicked() {
                            self.add_source_node(a);
                        }
                    }
                });
            });

            // The legend the founder asked for (S280): what the colours mean and what
            // the right-click menu's groups can actually do, visible without having to
            // wire anything first. Reads straight off the same data the canvas itself
            // uses (`SocketType`, `kind_spec`) — one source of truth, never a second
            // description that can drift from what the graph actually enforces.
            ui.separator();
            egui::CollapsingHeader::new("legend").default_open(false).show(ui, |ui| {
                ui.label("sockets — a wire's colour is what it carries");
                for t in SOCKET_TYPES {
                    let [r, g, b] = t.rgb();
                    ui.horizontal(|ui| {
                        let (rect, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
                        ui.painter().rect_filled(rect, 2.0, egui::Color32::from_rgb(r, g, b));
                        ui.label(format!("{} — {}", t.label(), t.carries()));
                    });
                }
                ui.add_space(6.0);
                ui.label("nodes — right-click the canvas to add one");
                ui.label("source: a library row you clicked. Its colour depends on what it is (media/curve/audio/model/path).");
                for (group, kinds) in NODE_GROUPS {
                    ui.label(format!("{}:", group));
                    for k in *kinds {
                        let spec = kind_spec(*k);
                        let inputs: Vec<&str> = spec.inputs.iter().map(|p| p.label).collect();
                        let takes = if inputs.is_empty() { "nothing".to_string() } else { inputs.join(" + ") };
                        let gives = spec.output.map(|o| o.label()).unwrap_or("nothing (terminal)");
                        ui.label(format!("  {} — takes {}, gives {}", spec.label, takes, gives));
                    }
                }
                ui.label("shot: the terminal every graph ends at. Takes one or more Layer/Matte outputs (stacked in the order you wire them) and gives nothing further.");
                ui.add_space(6.0);
                ui.label("a wire only lands if its colour matches the port. A refused wire says why in red, bottom-left.");
            });
        });

        /* ───────── shots + spec ───────── */
        egui::containers::Panel::right("right").default_size(320.0).show(ui, |ui| {
            ui.heading("shots");
            let mut open: Option<usize> = None;
            let mut remove: Option<usize> = None;
            for (i, s) in self.piece.shots.iter().enumerate() {
                ui.horizontal(|ui| {
                    let sel = self.shot_idx == Some(i);
                    if ui
                        .selectable_label(sel, format!("{:02}  {}  ({:.1}s)", i + 1, s.title, s.duration))
                        .clicked()
                    {
                        open = Some(i);
                    }
                    if ui.small_button("×").clicked() {
                        remove = Some(i);
                    }
                });
            }
            if let Some(i) = open {
                self.open_shot(i);
            }
            if let Some(i) = remove {
                self.commit_shot();
                self.piece.shots.remove(i);
                self.shot_idx = None;
            }
            if ui.button("+ shot").clicked() {
                self.commit_shot();
                let n = self.piece.shots.len() + 1;
                self.piece.shots.push(Shot {
                    id: format!("shot_{n:02}"),
                    title: "untitled".into(),
                    duration: 4.0,
                    // None means "inherit the piece's", which is a cut unless the
                    // piece says otherwise. A new shot never invents a transition.
                    transition: None,
                    source_ids: vec![],
                    nodes: None,
                });
                self.shot_idx = None;
                self.open_shot(n - 1);
            }

            if let Some(i) = self.shot_idx {
                if let Some(s) = self.piece.shots.get_mut(i) {
                    ui.separator();
                    ui.horizontal(|ui| {
                        ui.label("title");
                        ui.add(egui::TextEdit::singleline(&mut s.title).desired_width(180.0));
                    });
                    ui.horizontal(|ui| {
                        ui.label("seconds");
                        ui.add(egui::DragValue::new(&mut s.duration).range(0.1..=600.0).speed(0.1));
                    });
                    // Shot 01 has nothing to come from, so it gets no picker at all
                    // rather than a disabled one that invites the question.
                    if i > 0 {
                        ui.horizontal(|ui| {
                            ui.label("enters by");
                            let (mut name, mut secs) = split_transition(s.transition.as_deref());
                            let inherited = s.transition.is_none();
                            let shown = if inherited { "(piece)".to_string() } else { name.clone() };
                            let mut changed = false;
                            egui::ComboBox::from_id_salt(("trans", i))
                                .selected_text(shown)
                                .show_ui(ui, |ui| {
                                    if ui.selectable_label(inherited, "(piece)")
                                        .on_hover_text("inherit the piece's default")
                                        .clicked()
                                    {
                                        s.transition = None;
                                    }
                                    for t in TRANSITIONS {
                                        if ui.selectable_label(!inherited && name == t, t)
                                            .on_hover_text(transition_why(t))
                                            .clicked()
                                        {
                                            name = t.to_string();
                                            changed = true;
                                        }
                                    }
                                });
                            if !inherited && name != "cut" {
                                if ui
                                    .add(egui::DragValue::new(&mut secs).range(0.05..=3.0).speed(0.05).suffix("s"))
                                    .changed()
                                {
                                    changed = true;
                                }
                            }
                            if changed {
                                s.transition = Some(if name == "cut" {
                                    "cut".to_string()
                                } else {
                                    format!("{name} {secs:.2}")
                                });
                            }
                        });
                    }
                    // An untitled shot reaches the spec as "untitled" and stays that way
                    // in the finished file. Say it here, where it is still cheap to fix.
                    if s.title.trim().is_empty() || s.title == "untitled" {
                        ui.colored_label(egui::Color32::from_rgb(0xb0, 0x7d, 0x2a), "this shot has no title");
                    }
                }
            }

            ui.separator();
            let terms = terminal_count(&self.snarl);
            if self.shot_idx.is_some() && terms != 1 {
                ui.colored_label(
                    egui::Color32::from_rgb(0xc0, 0x39, 0x2b),
                    format!("{terms} terminals — a shot resolves to exactly one (§4)"),
                );
            }

            ui.separator();
            ui.heading(if self.rendering || !self.log.is_empty() { "render" } else { "spec" });
            egui::containers::ScrollArea::vertical().id_salt("out").show(ui, |ui| {
                if self.log.is_empty() {
                    ui.add(
                        egui::TextEdit::multiline(&mut self.spec.as_str())
                            .code_editor()
                            .desired_width(f32::INFINITY),
                    );
                } else {
                    for line in &self.log {
                        ui.monospace(line);
                    }
                }
            });
        });

        } // the side panels step aside for the board: six lanes need the width

        /* ───────── the ink well (§11) ───────── */
        // Founder ruling S263 (the web board already settled this — GraphCanvas.tsx,
        // app/globals.css): chrome stays cream, the canvas interior is a recessed ink
        // ground, because assets are additive-on-black and a cream canvas would preview
        // every thumbnail against a ground it never renders on. Same tokens, not new hues.
        const WELL: egui::Color32 = egui::Color32::from_rgb(0x14, 0x11, 0x0c); // --color-well
        const NODE: egui::Color32 = egui::Color32::from_rgb(0x20, 0x1a, 0x13); // --color-node
        const NODE_LINE: egui::Color32 = egui::Color32::from_rgba_premultiplied(0xc9, 0xa8, 0x4c, 51); // --color-node-line
        const NODE_TEXT: egui::Color32 = egui::Color32::from_rgb(0xf2, 0xec, 0xe0); // --color-node-text

        egui::containers::CentralPanel::default()
            .frame(egui::Frame::new().fill(WELL))
            .show(ui, |ui| {
            if self.show_board {
                self.board_ui(ui, NODE_TEXT);
                return;
            }
            if self.shot_idx.is_none() {
                ui.centered_and_justified(|ui| {
                    ui.colored_label(NODE_TEXT.gamma_multiply(0.6), "open a shot, or add one");
                });
                return;
            }
            let mut viewer = PlViewer { by_id: &self.by_id, last_refusal: self.refusal.take(), pics: &mut self.pics };
            let style = SnarlStyle {
                collapsible: Some(true),
                bg_frame: Some(egui::Frame::new().fill(WELL)),
                node_frame: Some(egui::Frame::new().fill(NODE).stroke(egui::Stroke::new(1.0, NODE_LINE)).corner_radius(6.0).inner_margin(6.0)),
                bg_pattern_stroke: Some(egui::Stroke::new(1.0, NODE_LINE)),
                ..Default::default()
            };
            SnarlWidget::new()
                .id(egui::Id::new("pl-canvas"))
                .style(style)
                .show(&mut self.snarl, &mut viewer, ui);
            self.refusal = viewer.last_refusal;
        });
    }
}
