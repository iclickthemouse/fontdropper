//! The FontDropper window.

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Frame,
    Id, Layout, Margin, RichText, Sense, Shape, Stroke, Vec2,
};
use fontdropper::cleanup::{scan_leftovers, Leftover, Removal};
use fontdropper::engine::{self, Cleanup, JobReport, Options, Outcome, Preview};
use fontdropper::fontmeta::{self, preview_ok};
use fontdropper::icon;
use fontdropper::installer::Target;
use fontdropper::settings::Settings;
use fontdropper::util::{file_name, human_size, plural, reveal_folder, TRASH_NAME};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

const BG: Color32 = Color32::from_rgb(0x12, 0x13, 0x1c);
const CARD: Color32 = Color32::from_rgb(0x1b, 0x1d, 0x2a);
const CARD_HI: Color32 = Color32::from_rgb(0x20, 0x2a, 0x40);
const BORDER: Color32 = Color32::from_rgb(0x2c, 0x30, 0x46);
const TEXT: Color32 = Color32::from_rgb(0xe8, 0xea, 0xf2);
const MUTED: Color32 = Color32::from_rgb(0x8a, 0x8f, 0xa8);
const ACCENT: Color32 = Color32::from_rgb(0x00, 0xd9, 0xff);
const GREEN: Color32 = Color32::from_rgb(0x3d, 0xdc, 0x97);
const AMBER: Color32 = Color32::from_rgb(0xff, 0xb5, 0x47);
const RED: Color32 = Color32::from_rgb(0xff, 0x6b, 0x6b);

const SEMIBOLD: &str = "semibold";

#[cfg(windows)]
const INSTALL_NOTE: &str = "Installs for your Windows account. No admin needed.";
#[cfg(target_os = "macos")]
const INSTALL_NOTE: &str = "Installs for your Mac user account. No admin needed.";
#[cfg(not(any(windows, target_os = "macos")))]
const INSTALL_NOTE: &str = "Installs for your user account. No admin needed.";

fn removed_word(recycled: bool) -> String {
    if recycled { format!("moved to the {TRASH_NAME}") } else { "deleted".to_string() }
}

pub fn run(initial: Vec<PathBuf>) -> Result<(), String> {
    let target = Target::from_env()?;
    let icon = egui::IconData { rgba: icon::icon_rgba(64), width: 64, height: 64 };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("FontDropper")
            .with_inner_size([780.0, 680.0])
            .with_min_inner_size([540.0, 480.0])
            .with_drag_and_drop(true)
            .with_icon(Arc::new(icon)),
        ..Default::default()
    };
    eframe::run_native(
        "FontDropper",
        options,
        Box::new(move |cc| Ok(Box::new(App::new(cc, target, initial)))),
    )
    .map_err(|e| e.to_string())
}

enum Command {
    Install { job: u64, paths: Vec<PathBuf>, options: Options },
    Scan { dir: PathBuf },
    Remove { paths: Vec<PathBuf>, recycle: bool },
}

enum Event {
    Progress { job: u64, text: String },
    Done { job: u64, report: JobReport },
    ScanProgress(String),
    ScanDone(Result<Vec<Leftover>, String>),
    RemoveDone { removed: usize, errors: Vec<String> },
}

fn spawn_worker(ctx: egui::Context, target: Target) -> (Sender<Command>, Receiver<Event>) {
    let (cmd_tx, cmd_rx) = channel::<Command>();
    let (evt_tx, evt_rx) = channel::<Event>();
    std::thread::spawn(move || {
        let send = |e: Event| {
            let _ = evt_tx.send(e);
            ctx.request_repaint();
        };
        for cmd in cmd_rx {
            match cmd {
                Command::Install { job, paths, options } => {
                    let report = engine::run(&paths, &options, &target, &mut |text| send(Event::Progress { job, text }));
                    send(Event::Done { job, report });
                }
                Command::Scan { dir } => {
                    let result = scan_leftovers(&dir, &target, &mut |t| send(Event::ScanProgress(t)));
                    send(Event::ScanDone(result));
                }
                Command::Remove { paths, recycle } => {
                    let removal = Removal { recycle };
                    let mut removed = 0;
                    let mut errors = Vec::new();
                    for p in paths {
                        match removal.remove(&p) {
                            Ok(()) => removed += 1,
                            Err(e) => errors.push(format!("{}: {e}", file_name(&p))),
                        }
                    }
                    send(Event::RemoveDone { removed, errors });
                }
            }
        }
    });
    (cmd_tx, evt_rx)
}

enum JobState {
    Running(String),
    Done(JobReport),
}

struct Job {
    id: u64,
    title: String,
    state: JobState,
}

enum Tidy {
    Scanning(String),
    Results(Vec<(Leftover, bool)>),
    Removing,
    Finished(String),
}

struct App {
    settings: Settings,
    target: Target,
    tx: Sender<Command>,
    rx: Receiver<Event>,
    jobs: Vec<Job>,
    next_job: u64,
    fonts: FontDefinitions,
    base_chain: Vec<String>,
    registered: HashSet<String>,
    /// Preview fonts become usable one frame after they're registered.
    ready: HashSet<String>,
    pending_ready: Vec<String>,
    tidy: Option<Tidy>,
    downloads: Option<PathBuf>,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>, target: Target, initial: Vec<PathBuf>) -> Self {
        let ctx = &cc.egui_ctx;
        let (fonts, base_chain) = ui_fonts();
        ctx.set_fonts(fonts.clone());
        style(ctx);
        let (tx, rx) = spawn_worker(ctx.clone(), target.clone());
        let mut app = Self {
            settings: Settings::load(),
            target,
            tx,
            rx,
            jobs: Vec::new(),
            next_job: 1,
            fonts,
            base_chain,
            registered: HashSet::new(),
            ready: HashSet::new(),
            pending_ready: Vec::new(),
            tidy: None,
            // FONTDROPPER_DOWNLOADS points the Tidy dialog somewhere else (for testing).
            downloads: std::env::var_os("FONTDROPPER_DOWNLOADS").map(PathBuf::from).or_else(dirs::download_dir),
        };
        if !initial.is_empty() {
            app.start_job(initial);
        }
        app
    }

    fn start_job(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let id = self.next_job;
        self.next_job += 1;
        let title = match paths.as_slice() {
            [one] => file_name(one),
            [first, rest @ ..] => format!("{} + {} more", file_name(first), rest.len()),
            [] => unreachable!(),
        };
        self.jobs.insert(0, Job { id, title, state: JobState::Running("Starting".into()) });
        let _ = self.tx.send(Command::Install { job: id, paths, options: self.settings.options() });
    }

    fn handle_events(&mut self, ctx: &egui::Context) {
        // Fonts registered last frame are live now.
        for key in self.pending_ready.drain(..) {
            self.ready.insert(key);
        }
        let mut new_fonts = false;
        while let Ok(event) = self.rx.try_recv() {
            match event {
                Event::Progress { job, text } => {
                    if let Some(j) = self.jobs.iter_mut().find(|j| j.id == job) {
                        j.state = JobState::Running(text);
                    }
                }
                Event::Done { job, report } => {
                    for f in &report.fonts {
                        if let Some(p) = &f.preview {
                            new_fonts |= self.register_preview(p);
                        }
                    }
                    if let Some(j) = self.jobs.iter_mut().find(|j| j.id == job) {
                        j.state = JobState::Done(report);
                    }
                }
                Event::ScanProgress(text) => {
                    if let Some(Tidy::Scanning(_)) = self.tidy {
                        self.tidy = Some(Tidy::Scanning(text));
                    }
                }
                Event::ScanDone(result) => {
                    self.tidy = Some(match result {
                        Ok(items) => Tidy::Results(items.into_iter().map(|l| (l, true)).collect()),
                        Err(e) => Tidy::Finished(e),
                    });
                }
                Event::RemoveDone { removed, errors } => {
                    let place = if self.settings.use_recycle_bin { format!("moved to the {TRASH_NAME}") } else { "deleted".to_string() };
                    let mut msg = format!("{} {place}.", plural(removed, "item", "items"));
                    if !errors.is_empty() {
                        msg.push_str(&format!("\n\nCouldn't remove {}:\n{}", plural(errors.len(), "item", "items"), errors.join("\n")));
                    }
                    self.tidy = Some(Tidy::Finished(msg));
                }
            }
        }
        if new_fonts {
            ctx.set_fonts(self.fonts.clone());
            ctx.request_repaint();
        }
    }

    fn register_preview(&mut self, p: &Preview) -> bool {
        if !self.registered.insert(p.key.clone()) {
            return false;
        }
        let blob: Arc<dyn AsRef<[u8]> + Send + Sync> = p.bytes.clone();
        self.fonts.font_data.insert(p.key.clone(), Arc::new(FontData::from_blob(blob, p.index)));
        let mut chain = vec![p.key.clone()];
        chain.extend(self.base_chain.iter().cloned());
        self.fonts.families.insert(FontFamily::Name(p.key.clone().into()), chain);
        self.pending_ready.push(p.key.clone());
        true
    }

    fn pick_files(&mut self) {
        let picked = rfd::FileDialog::new()
            .set_title("Choose fonts or font archives")
            .add_filter("Fonts and archives", &["zip", "rar", "7z", "tar", "gz", "tgz", "ttf", "otf", "ttc", "otc", "woff", "woff2"])
            .add_filter("All files", &["*"])
            .pick_files();
        if let Some(paths) = picked {
            self.start_job(paths);
        }
    }

    fn pick_folder(&mut self) {
        if let Some(dir) = rfd::FileDialog::new().set_title("Choose a folder of fonts").pick_folder() {
            self.start_job(vec![dir]);
        }
    }

    fn drop_zone(&mut self, ui: &mut egui::Ui) {
        let hovering = ui.ctx().input(|i| !i.raw.hovered_files.is_empty());
        let busy = self.jobs.iter().any(|j| matches!(j.state, JobState::Running(_)));
        let height = if self.jobs.is_empty() { 220.0 } else { 150.0 };
        let (rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::click());
        let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
        let hot = hovering || response.hovered();
        let painter = ui.painter();
        painter.rect_filled(rect, CornerRadius::same(14), if hot { CARD_HI } else { CARD });
        let border = if hovering { ACCENT } else if response.hovered() { ACCENT.gamma_multiply(0.6) } else { BORDER };
        let r = rect.shrink(1.0);
        let corners = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
        painter.extend(Shape::dashed_line(&corners, Stroke::new(1.5, border), 8.0, 6.0));

        let c = rect.center();
        let compact = height < 200.0;
        let icon_y = if compact { c.y - 34.0 } else { c.y - 48.0 };
        draw_drop_icon(painter, egui::pos2(c.x, icon_y), if hovering { ACCENT } else { MUTED }, if compact { 0.8 } else { 1.0 });
        let title = if hovering { "Release to install" } else { "Drop fonts here" };
        let title_y = if compact { c.y + 6.0 } else { c.y + 4.0 };
        painter.text(egui::pos2(c.x, title_y), Align2::CENTER_CENTER, title, FontId::new(20.0, FontFamily::Name(SEMIBOLD.into())), TEXT);
        painter.text(
            egui::pos2(c.x, title_y + 26.0),
            Align2::CENTER_CENTER,
            "ZIP · RAR · 7Z · TAR.GZ archives, folders, or TTF · OTF · TTC files",
            FontId::proportional(13.0),
            MUTED,
        );
        let hint = if busy { "Working… you can keep dropping" } else { "or click to choose files" };
        painter.text(egui::pos2(c.x, title_y + 48.0), Align2::CENTER_CENTER, hint, FontId::proportional(13.0), ACCENT);

        if response.clicked() {
            self.pick_files();
        }
    }

    fn options_row(&mut self, ui: &mut egui::Ui) {
        let before = self.settings.clone();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 18.0;
            ui.checkbox(&mut self.settings.delete_originals, "Remove originals")
                .on_hover_text("Once every font in a dropped archive, folder or file is installed, remove it.");
            ui.add_enabled_ui(self.settings.delete_originals, |ui| {
                ui.checkbox(&mut self.settings.use_recycle_bin, format!("Use {TRASH_NAME}"))
                    .on_hover_text("Off: delete permanently instead.");
                ui.checkbox(&mut self.settings.sweep_duplicates, "Remove duplicate downloads")
                    .on_hover_text("Removes identical re-downloads like \"Inter (1).zip\" and folders unzipped from the same archive.");
            });
            ui.checkbox(&mut self.settings.prefer_otf, "Prefer OTF over TTF")
                .on_hover_text("When a download has the same font in both formats, install only the OTF (or only the TTF when off).");
        });
        if self.settings != before {
            self.settings.save();
        }
    }

    fn activity(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Activity").font(FontId::new(15.0, FontFamily::Name(SEMIBOLD.into()))).color(TEXT));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let done = self.jobs.iter().any(|j| matches!(j.state, JobState::Done(_)));
                if done && ui.add(egui::Button::new(RichText::new("Clear").color(MUTED)).frame(false)).clicked() {
                    self.jobs.retain(|j| matches!(j.state, JobState::Running(_)));
                }
                let edit = egui::TextEdit::singleline(&mut self.settings.sample_text)
                    .desired_width(260.0)
                    .hint_text("Preview text");
                if ui.add(edit).on_hover_text("Text used for font previews").changed() {
                    self.settings.save();
                }
            });
        });
        ui.add_space(6.0);
        if self.jobs.is_empty() {
            ui.add_space(24.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("Installed fonts will show up here with a preview.").color(MUTED));
                ui.add_space(4.0);
                if ui.link("Or choose a folder of fonts…").clicked() {
                    self.pick_folder();
                }
            });
            return;
        }
        let sample = if self.settings.sample_text.trim().is_empty() {
            "The quick brown fox jumps over the lazy dog".to_string()
        } else {
            self.settings.sample_text.clone()
        };
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let only_one = self.jobs.len() == 1;
            for job in &self.jobs {
                job_card(ui, job, &sample, &self.ready, only_one);
                ui.add_space(10.0);
            }
        });
    }

    fn footer(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let where_ = if self.target.sandbox { "Sandbox mode" } else { INSTALL_NOTE };
            ui.label(RichText::new(where_).color(MUTED).size(12.5));
            if ui.link(RichText::new("Open fonts folder").size(12.5)).clicked() {
                let _ = std::fs::create_dir_all(&self.target.font_dir);
                reveal_folder(&self.target.font_dir);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let enabled = self.tidy.is_none() && self.downloads.is_some();
                let button = egui::Button::new(RichText::new("Tidy Downloads…").color(TEXT)).corner_radius(CornerRadius::same(8));
                if ui
                    .add_enabled(enabled, button)
                    .on_hover_text("Find font downloads you no longer need: already-installed archives, folders and files, and identical re-downloads.")
                    .clicked()
                    && let Some(dir) = self.downloads.clone() {
                        self.tidy = Some(Tidy::Scanning("Looking through Downloads".into()));
                        let _ = self.tx.send(Command::Scan { dir });
                    }
                if ui.add(egui::Button::new(RichText::new("Choose folder…").color(TEXT)).corner_radius(CornerRadius::same(8))).clicked() {
                    self.pick_folder();
                }
            });
        });
    }

    fn tidy_dialog(&mut self, ctx: &egui::Context) {
        let Some(tidy) = &mut self.tidy else { return };
        let mut close = false;
        let mut remove: Option<Vec<PathBuf>> = None;
        let downloads = self.downloads.clone().unwrap_or_default();
        let recycle = self.settings.use_recycle_bin;
        let modal = egui::Modal::new(Id::unique("tidy-downloads"))
            .frame(Frame::new().fill(CARD).stroke(Stroke::new(1.0, BORDER)).corner_radius(CornerRadius::same(14)).inner_margin(Margin::same(20)))
            .show(ctx, |ui| {
                ui.set_width(560.0);
                ui.label(RichText::new("Tidy Downloads").font(FontId::new(19.0, FontFamily::Name(SEMIBOLD.into()))).color(TEXT));
                ui.label(RichText::new(downloads.display().to_string()).color(MUTED).size(12.5));
                ui.add_space(12.0);
                match tidy {
                    Tidy::Scanning(msg) => {
                        ui.horizontal(|ui| {
                            ui.add(egui::Spinner::new().size(16.0).color(ACCENT));
                            ui.label(RichText::new(msg.as_str()).color(MUTED));
                        });
                    }
                    Tidy::Removing => {
                        ui.horizontal(|ui| {
                            ui.add(egui::Spinner::new().size(16.0).color(ACCENT));
                            ui.label(RichText::new("Removing…").color(MUTED));
                        });
                    }
                    Tidy::Finished(msg) => {
                        ui.label(RichText::new(msg.as_str()).color(TEXT));
                        ui.add_space(12.0);
                        if ui.button("Close").clicked() {
                            close = true;
                        }
                    }
                    Tidy::Results(items) if items.is_empty() => {
                        ui.label(RichText::new("Nothing to tidy. No leftover font downloads here.").color(TEXT));
                        ui.add_space(12.0);
                        if ui.button("Close").clicked() {
                            close = true;
                        }
                    }
                    Tidy::Results(items) => {
                        ui.label(
                            RichText::new("These fonts are already installed, or the items are identical copies of another download. Removing them doesn't uninstall anything.")
                                .color(MUTED),
                        );
                        ui.add_space(8.0);
                        egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                            for (item, keep) in items.iter_mut() {
                                ui.horizontal(|ui| {
                                    ui.checkbox(keep, "");
                                    ui.vertical(|ui| {
                                        ui.horizontal(|ui| {
                                            ui.label(RichText::new(file_name(&item.path)).color(TEXT));
                                            ui.label(RichText::new(human_size(item.size)).color(MUTED).size(12.0));
                                        });
                                        ui.label(RichText::new(&item.reason).color(MUTED).size(12.0));
                                    });
                                });
                                ui.add_space(4.0);
                            }
                        });
                        ui.add_space(12.0);
                        let chosen: Vec<PathBuf> = items.iter().filter(|(_, k)| *k).map(|(l, _)| l.path.clone()).collect();
                        let total: u64 = items.iter().filter(|(_, k)| *k).map(|(l, _)| l.size).sum();
                        ui.horizontal(|ui| {
                            let verb = if recycle { format!("Move to {TRASH_NAME}") } else { "Delete".to_string() };
                            let label = format!("{verb} ({}, {})", plural(chosen.len(), "item", "items"), human_size(total));
                            let button = egui::Button::new(RichText::new(label).color(BG)).fill(ACCENT).corner_radius(CornerRadius::same(8));
                            if ui.add_enabled(!chosen.is_empty(), button).clicked() {
                                remove = Some(chosen);
                            }
                            if ui.button("Cancel").clicked() {
                                close = true;
                            }
                        });
                    }
                }
            });
        let busy = matches!(self.tidy, Some(Tidy::Scanning(_)) | Some(Tidy::Removing));
        if modal.should_close() && !busy {
            close = true;
        }
        if let Some(paths) = remove {
            self.tidy = Some(Tidy::Removing);
            let _ = self.tx.send(Command::Remove { paths, recycle });
        } else if close {
            self.tidy = None;
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.handle_events(&ctx);

        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        if !dropped.is_empty() {
            self.start_job(dropped);
        }

        egui::Panel::bottom("footer")
            .frame(Frame::new().fill(BG).inner_margin(Margin { left: 20, right: 20, top: 10, bottom: 12 }))
            .show_separator_line(false)
            .show(ui, |ui| self.footer(ui));

        egui::CentralPanel::default()
            .frame(Frame::new().fill(BG).inner_margin(Margin { left: 20, right: 20, top: 18, bottom: 6 }))
            .show(ui, |ui| {
                ui.label(RichText::new("FontDropper").font(FontId::new(26.0, FontFamily::Name(SEMIBOLD.into()))).color(TEXT));
                ui.label(RichText::new("Drop fonts in. They get installed, and the downloads get tidied away.").color(MUTED));
                ui.add_space(14.0);
                self.drop_zone(ui);
                ui.add_space(10.0);
                self.options_row(ui);
                ui.add_space(14.0);
                self.activity(ui);
            });

        self.tidy_dialog(&ctx);
    }
}

fn draw_drop_icon(painter: &egui::Painter, center: egui::Pos2, color: Color32, scale: f32) {
    let s = |x: f32, y: f32| egui::pos2(center.x + x * scale, center.y + y * scale);
    let stroke = Stroke::new(2.5 * scale, color);
    painter.line_segment([s(0.0, -18.0), s(0.0, 6.0)], stroke);
    painter.add(Shape::line(vec![s(-9.0, -3.0), s(0.0, 6.0), s(9.0, -3.0)], stroke));
    painter.add(Shape::line(vec![s(-18.0, 2.0), s(-18.0, 14.0), s(18.0, 14.0), s(18.0, 2.0)], stroke));
}

fn outcome_color(o: &Outcome) -> Color32 {
    match o {
        Outcome::Installed | Outcome::Updated => GREEN,
        Outcome::AlreadyInstalled | Outcome::Duplicate { .. } => ACCENT.gamma_multiply(0.7),
        Outcome::WebFont | Outcome::Unsupported(_) | Outcome::Invalid(_) | Outcome::SystemHasOtherVersion => AMBER,
        Outcome::Failed(_) => RED,
    }
}

fn job_card(ui: &mut egui::Ui, job: &Job, sample: &str, ready: &HashSet<String>, only_one: bool) {
    Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0, BORDER))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.add(egui::Label::new(RichText::new(&job.title).font(FontId::new(15.0, FontFamily::Name(SEMIBOLD.into()))).color(TEXT)).truncate());
            });
            match &job.state {
                JobState::Running(text) => {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(14.0).color(ACCENT));
                        ui.label(RichText::new(text).color(MUTED));
                    });
                }
                JobState::Done(report) => done_body(ui, job.id, report, sample, ready, only_one),
            }
        });
}

fn done_body(ui: &mut egui::Ui, id: u64, report: &JobReport, sample: &str, ready: &HashSet<String>, only_one: bool) {
    let installed = report.count(|o| matches!(o, Outcome::Installed));
    let updated = report.count(|o| matches!(o, Outcome::Updated));
    let already = report.count(|o| matches!(o, Outcome::AlreadyInstalled));
    let dupes = report.count(|o| matches!(o, Outcome::Duplicate { .. }));
    let skipped = report.count(|o| matches!(o, Outcome::WebFont | Outcome::Unsupported(_) | Outcome::Invalid(_) | Outcome::SystemHasOtherVersion));
    let failed = report.count(|o| matches!(o, Outcome::Failed(_)));

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 14.0;
        let mut chip = |n: usize, text: String, color: Color32| {
            if n > 0 {
                ui.label(RichText::new(text).color(color));
            }
        };
        chip(installed, format!("✓ {installed} installed"), GREEN);
        chip(updated, format!("↻ {updated} updated"), GREEN);
        chip(already, format!("= {already} already installed"), ACCENT.gamma_multiply(0.8));
        chip(dupes, format!("{} skipped as duplicates", dupes), MUTED);
        chip(skipped, format!("⚠ {skipped} not installable"), AMBER);
        chip(failed, format!("✕ {failed} failed"), RED);
        if report.fonts.is_empty() {
            ui.label(RichText::new("No fonts found").color(AMBER));
        }
    });

    for s in &report.sources {
        if let Some(e) = &s.error {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("✕").color(RED).size(12.5));
                ui.label(RichText::new(format!("{}: {e}", s.name)).color(RED).size(12.5));
            });
        }
        let (icon, text, color) = match &s.cleanup {
            Cleanup::Off => continue,
            Cleanup::Removed { recycled } => (
                "✓",
                format!("{} {}", s.name, removed_word(*recycled)),
                MUTED,
            ),
            Cleanup::RemovedFonts { count, recycled, reason } => (
                "✓",
                format!(
                    "{}: {} {}; {reason}",
                    s.name,
                    plural(*count, "font file", "font files"),
                    removed_word(*recycled)
                ),
                MUTED,
            ),
            Cleanup::Kept(why) => ("•", format!("{}: {why}", s.name), AMBER),
            Cleanup::Failed(why) => ("✕", format!("{}: couldn't remove ({why})", s.name), RED),
        };
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(icon).color(color).size(12.5));
            ui.label(RichText::new(text).color(color).size(12.5));
        });
        if !s.also_removed.is_empty() {
            let names: Vec<String> = s.also_removed.iter().map(|p| file_name(p)).collect();
            ui.label(RichText::new(format!("   also removed duplicate {}: {}", if names.len() == 1 { "copy" } else { "copies" }, names.join(", "))).color(MUTED).size(12.5));
        }
    }

    if report.fonts.is_empty() {
        return;
    }
    ui.add_space(4.0);
    let open_by_default = only_one && report.fonts.len() <= 12;
    egui::CollapsingHeader::new(RichText::new(format!("Fonts ({})", report.fonts.len())).color(MUTED))
        .id_salt(("fonts", id))
        .default_open(open_by_default)
        .show(ui, |ui| {
            for f in &report.fonts {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                    ui.painter().circle_filled(rect.center(), 4.0, outcome_color(&f.outcome));
                    ui.label(RichText::new(&f.name).color(TEXT).font(FontId::new(14.0, FontFamily::Name(SEMIBOLD.into()))));
                    if let Some(fmt) = f.format {
                        ui.label(RichText::new(fmt.label()).color(MUTED).size(11.5));
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add(egui::Label::new(RichText::new(f.outcome.describe()).color(outcome_color(&f.outcome)).size(12.0)).truncate());
                    });
                });
                if let Some(p) = f.preview.as_ref().filter(|p| ready.contains(&p.key)) {
                    ui.add(
                        egui::Label::new(RichText::new(sample).font(FontId::new(26.0, FontFamily::Name(p.key.clone().into()))).color(TEXT))
                            .truncate(),
                    );
                }
                ui.label(RichText::new(location_text(f.installed_path.as_deref(), &f.location)).color(MUTED).size(11.5));
            }
        });
}

fn location_text(installed: Option<&Path>, location: &str) -> String {
    match installed {
        Some(p) => format!("{location}  →  {}", file_name(p)),
        None => location.to_string(),
    }
}

/// A face to load: a font file and, for collections, which styles to look for.
type FontChoice = (PathBuf, &'static [&'static str]);

/// The interface fonts, in order of preference: (regular, semibold, symbol fallback).
#[cfg(windows)]
fn ui_font_choices() -> [Vec<FontChoice>; 3] {
    let dir = PathBuf::from(std::env::var_os("WINDIR").unwrap_or_else(|| "C:\\Windows".into())).join("Fonts");
    [
        vec![(dir.join("segoeui.ttf"), &[])],
        vec![(dir.join("seguisb.ttf"), &[])],
        vec![(dir.join("seguisym.ttf"), &[])],
    ]
}

#[cfg(not(windows))]
fn ui_font_choices() -> [Vec<FontChoice>; 3] {
    let f = PathBuf::from;
    [
        vec![
            (f("/System/Library/Fonts/HelveticaNeue.ttc"), &["Regular"]),
            (f("/System/Library/Fonts/Helvetica.ttc"), &["Regular"]),
            (f("/System/Library/Fonts/Supplemental/Arial.ttf"), &[]),
        ],
        vec![
            (f("/System/Library/Fonts/HelveticaNeue.ttc"), &["Medium"]),
            (f("/System/Library/Fonts/Helvetica.ttc"), &["Bold"]),
            (f("/System/Library/Fonts/Supplemental/Arial Bold.ttf"), &[]),
        ],
        vec![(f("/System/Library/Fonts/Apple Symbols.ttf"), &[])],
    ]
}

/// Which face of a font file to use: the first whose style is one of `styles`, or the
/// first face when `styles` is empty.
fn face_index(bytes: &[u8], styles: &[&str]) -> Option<u32> {
    if styles.is_empty() {
        return Some(0);
    }
    let info = fontmeta::parse(bytes).ok()?;
    info.faces
        .iter()
        .position(|f| styles.iter().any(|s| f.subfamily.eq_ignore_ascii_case(s)))
        .map(|i| i as u32)
}

/// The system's interface font (Segoe UI on Windows, Helvetica Neue on a Mac), with
/// egui's own fonts as fallback. Returns the definitions and the fallback chain previews use.
fn ui_fonts() -> (FontDefinitions, Vec<String>) {
    let mut fonts = FontDefinitions::default();
    let [regular, semibold, symbols] = ui_font_choices();
    let mut load = |key: &str, choices: &[FontChoice]| -> bool {
        for (file, styles) in choices {
            let Ok(bytes) = std::fs::read(file) else { continue };
            let Some(index) = face_index(&bytes, styles) else { continue };
            let bytes = Arc::new(bytes);
            if !preview_ok(&bytes, index) {
                continue;
            }
            let blob: Arc<dyn AsRef<[u8]> + Send + Sync> = bytes;
            fonts.font_data.insert(key.to_string(), Arc::new(FontData::from_blob(blob, index)));
            return true;
        }
        false
    };
    let regular = load("ui-regular", &regular);
    let semibold = load("ui-semibold", &semibold);
    let symbols = load("ui-symbols", &symbols);

    let proportional = fonts.families.entry(FontFamily::Proportional).or_default();
    if regular {
        proportional.insert(0, "ui-regular".into());
    }
    if symbols {
        proportional.push("ui-symbols".into());
    }
    let base_chain = proportional.clone();
    let mut semibold_chain = Vec::new();
    if semibold {
        semibold_chain.push("ui-semibold".to_string());
    }
    semibold_chain.extend(base_chain.iter().cloned());
    fonts.families.insert(FontFamily::Name(SEMIBOLD.into()), semibold_chain);
    (fonts, base_chain)
}

fn style(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = BG;
    visuals.window_fill = CARD;
    visuals.extreme_bg_color = Color32::from_rgb(0x0e, 0x0f, 0x17);
    visuals.faint_bg_color = CARD;
    visuals.override_text_color = None;
    visuals.hyperlink_color = ACCENT;
    visuals.selection.bg_fill = ACCENT.gamma_multiply(0.35);
    visuals.selection.stroke = Stroke::new(1.0, ACCENT);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
    visuals.widgets.inactive.bg_fill = Color32::from_rgb(0x26, 0x29, 0x3b);
    visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(0x26, 0x29, 0x3b);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(0x30, 0x34, 0x4c);
    visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(0x30, 0x34, 0x4c);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, ACCENT.gamma_multiply(0.6));
    visuals.widgets.active.bg_fill = Color32::from_rgb(0x36, 0x3b, 0x56);
    visuals.widgets.active.weak_bg_fill = Color32::from_rgb(0x36, 0x3b, 0x56);
    for w in [&mut visuals.widgets.inactive, &mut visuals.widgets.hovered, &mut visuals.widgets.active] {
        w.corner_radius = CornerRadius::same(6);
    }
    ctx.set_visuals_of(egui::Theme::Dark, visuals.clone());
    ctx.set_visuals_of(egui::Theme::Light, visuals);
    ctx.set_theme(egui::ThemePreference::Dark);
    ctx.all_styles_mut(|style| {
        style.spacing.item_spacing = Vec2::new(8.0, 6.0);
        style.spacing.button_padding = Vec2::new(12.0, 6.0);
        style.spacing.interact_size.y = 26.0;
        use egui::TextStyle;
        style.text_styles.insert(TextStyle::Body, FontId::proportional(14.5));
        style.text_styles.insert(TextStyle::Button, FontId::proportional(14.0));
        style.text_styles.insert(TextStyle::Small, FontId::proportional(12.0));
    });
}
