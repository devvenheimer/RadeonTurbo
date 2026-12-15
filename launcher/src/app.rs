use std::sync::{Arc, Mutex};

use crate::config::{FsrScale, LauncherConfig, UpscalerMode};
use crate::detect::{RuntimeStatus, probe_runtime};
use crate::runner::{self, CompileProgress};
use crate::theme::*;
use eframe::egui::{self, *};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tab {
    Play,
    Compile,
    Settings,
}

struct Preset {
    name: &'static str,
    detail: &'static str,
    glyph: Glyph,
    tint: Color32,
    scale: Option<FsrScale>,
}

const PRESETS: [Preset; 4] = [
    Preset {
        name: "Native AA",
        detail: "1080p  /  RX 6600 tuned",
        glyph: Glyph::Display,
        tint: CORAL,
        scale: Some(FsrScale::NativeAA),
    },
    Preset {
        name: "FSR Quality",
        detail: "1080p  /  720p internal",
        glyph: Glyph::Layers,
        tint: SKY,
        scale: Some(FsrScale::Quality),
    },
    Preset {
        name: "Adaptive",
        detail: "1080p  /  Dynamic scale",
        glyph: Glyph::Gauge,
        tint: MINT,
        scale: Some(FsrScale::Adaptive),
    },
    Preset {
        name: "Ray tracing",
        detail: "Hardware RT  /  12 GB+",
        glyph: Glyph::Rays,
        tint: LILAC,
        scale: None,
    },
];

impl Preset {
    fn active(&self, cfg: &LauncherConfig) -> bool {
        match self.scale {
            Some(scale) => {
                !cfg.ray_tracing
                    && cfg.reflection_fix
                    && cfg.resolution == "1920x1080"
                    && cfg.upscaler == UpscalerMode::Fsr
                    && cfg.fsr_scale == scale
            }
            None => cfg.ray_tracing,
        }
    }

    fn apply(&self, cfg: &mut LauncherConfig) {
        cfg.ray_tracing = self.scale.is_none();
        if let Some(scale) = self.scale {
            cfg.resolution = "1920x1080".into();
            cfg.upscaler = UpscalerMode::Fsr;
            cfg.fsr_scale = scale;
            cfg.reflection_fix = true;
        }
    }

    fn show(&self, ui: &Ui, r: Rect, active: bool) -> bool {
        let response = action(ui, r, self.name, true);
        let p = ui.painter();
        let hot = response.hovered();
        p.rect_filled(r, 11, if hot { PANEL } else { GLASS });
        if active {
            p.rect_filled(r, 11, self.tint.gamma_multiply(0.12));
        }
        let edge = if active {
            self.tint
        } else if hot {
            MUTED
        } else {
            EDGE
        };
        p.rect_stroke(
            r,
            11,
            Stroke::new(if active { 1.5_f32 } else { 1_f32 }, edge),
            StrokeKind::Inside,
        );
        let x = r.left() + 14.;
        let top = r.top() + r.height() * 0.32;
        glyph(p, pos2(x + 10., top), self.glyph, self.tint);
        let mark = pos2(r.right() - 20., top);
        if active {
            p.circle_filled(mark, 8., self.tint);
            glyph(p, mark, Glyph::Check, NIGHT);
        } else {
            p.circle_stroke(mark, 6.5, Stroke::new(1.2_f32, edge));
        }
        let narrow = r.width() < 195.;
        p.text(
            pos2(x + 30., top),
            Align2::LEFT_CENTER,
            self.name,
            bold(if narrow { 13. } else { 15. }),
            TEXT,
        );
        p.text(
            pos2(x, r.top() + r.height() * 0.70),
            Align2::LEFT_CENTER,
            self.detail,
            FontId::proportional(if narrow { 12.5 } else { 13.5 }),
            MUTED,
        );
        response.clicked()
    }
}

pub struct LauncherApp {
    tab: Tab,
    art: Art,
    status: RuntimeStatus,
    cfg: LauncherConfig,
    compile: Arc<Mutex<CompileProgress>>,
    toast: Option<(String, bool)>,
    #[cfg(feature = "bootstrap")]
    setup: Option<crate::bootstrap::Setup>,
}

impl LauncherApp {
    pub fn new(ctx: &Context, icon: IconData) -> Self {
        let status = probe_runtime();
        let cfg = LauncherConfig::load(&status.root, &status.gpu);
        Self {
            tab: Tab::Play,
            art: Art::load(ctx, icon),
            status,
            cfg,
            compile: Arc::new(Mutex::new(CompileProgress::default())),
            toast: None,
            #[cfg(feature = "bootstrap")]
            setup: crate::bootstrap::Setup::needed().then(Default::default),
        }
    }

    fn save_config(&mut self) {
        if let Err(e) = self.cfg.save(&self.status.root) {
            self.toast = Some((format!("Failed to save settings: {e}"), true));
        }
    }

    fn header(&mut self, ui: &mut Ui) {
        let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 60.), Sense::hover());
        let p = ui.painter();
        p.rect_filled(bar, 0, Color32::from_rgb(18, 18, 33));
        p.hline(bar.x_range(), bar.bottom() - 1., Stroke::new(1_f32, EDGE));
        let y = bar.center().y;
        p.image(
            self.art.emblem.id(),
            Rect::from_center_size(pos2(36., y), Vec2::splat(35.)),
            Rect::from_min_max(Pos2::ZERO, pos2(1., 1.)),
            Color32::WHITE,
        );
        p.text(
            pos2(61., y),
            Align2::LEFT_CENTER,
            "RadeonTurbo",
            bold(19.),
            TEXT,
        );
        p.vline(218., y - 12.0..=y + 12., Stroke::new(1_f32, EDGE));
        let mut x = (bar.center().x - 166.).max(230.);
        for (tab, label, icon, width) in [
            (Tab::Play, "Play", Glyph::Play, 88.),
            (Tab::Compile, "Compile", Glyph::Code, 118.),
            (Tab::Settings, "Settings", Glyph::Settings, 118.),
        ] {
            let r = Rect::from_min_size(pos2(x, bar.top() + 5.), vec2(width, bar.height() - 10.));
            let hit = action(ui, r, label, true);
            if hit.clicked() {
                self.tab = tab;
            }
            let active = self.tab == tab;
            if hit.hovered() {
                p.rect_filled(r, 8, Color32::from_white_alpha(9));
            }
            let ink = if active || hit.hovered() { TEXT } else { MUTED };
            glyph(p, pos2(x + 20., y), icon, if active { CORAL } else { ink });
            p.text(
                pos2(x + 38., y),
                Align2::LEFT_CENTER,
                label,
                FontId::proportional(16.),
                ink,
            );
            if active {
                self.art.gradient(
                    p,
                    Rect::from_min_size(pos2(x + 6., bar.bottom() - 4.), vec2(width - 12., 4.)),
                    2,
                );
            }
            x += width + 3.;
        }
        let gpu = &self.status.gpu;
        let gb = gpu.vram_mb as f32 / 1024.;
        let full = format!("{}  /  {gb:.1} GB  /  {}", gpu.name, gpu.rdna_hint);
        let name = gpu.name.trim_start_matches("AMD ");
        let label = if gpu.vram_mb > 0 {
            format!("{name}  /  {gb:.0} GB")
        } else {
            name.to_string()
        };
        let width = (bar.right() - x - 26.).min(276.);
        let r = Rect::from_center_size(pos2(bar.right() - 18. - width / 2., y), vec2(width, 30.));
        let mut job =
            egui::text::LayoutJob::simple_singleline(label, FontId::proportional(13.), TEXT);
        job.wrap = egui::text::TextWrapping::truncate_at_width(width - 40.);
        let text = p.layout_job(job);
        let r = Rect::from_min_max(pos2(r.right() - text.size().x - 38., r.top()), r.max);
        p.rect_filled(r, 15, NIGHT);
        p.rect_stroke(r, 15, Stroke::new(1_f32, EDGE), StrokeKind::Inside);
        p.circle_filled(
            r.left_center() + vec2(14., 0.),
            4.,
            if gpu.vendor_id == 0 { PEACH } else { MINT },
        );
        p.galley(r.left_center() + vec2(26., -text.size().y / 2.), text, TEXT);
        ui.interact(r, ui.id().with("gpu"), Sense::hover())
            .on_hover_text(full);
    }

    fn hero(&mut self, ui: &mut Ui, r: Rect, valid: bool) {
        let busy = self.compile.lock().is_ok_and(|s| s.running);
        let ready = valid && self.status.larp_exists && !busy;
        let p = ui.painter();
        self.art.banner(p, r);
        let compact = r.height() < 244.;
        let x = r.left() + if compact { 23. } else { 30. };
        let y = r.center().y;
        let step = if compact { 0.82 } else { 1. };
        let label = pos2(x, y - 94. * step);
        p.text(
            label,
            Align2::LEFT_CENTER,
            "L E O N I D A",
            bold(13.),
            PEACH,
        );
        p.hline(x + 112.0..=x + 161., label.y, Stroke::new(2_f32, CORAL));
        p.text(
            pos2(x - 2., y - 51. * step),
            Align2::LEFT_CENTER,
            "RadeonTurbo",
            bold(60. * step),
            TEXT,
        );

        let scale = match self.cfg.upscaler {
            UpscalerMode::Off => "Native".to_string(),
            UpscalerMode::Fsr => format!(
                "FSR {}  {}",
                self.cfg.fsr_version,
                self.cfg.fsr_scale.label()
            ),
        };
        let rt = if self.cfg.ray_tracing {
            "Hardware RT"
        } else if self.cfg.reflection_fix {
            "RT off + reflection fix"
        } else {
            "RT off / legacy"
        };
        let summary = format!(
            "Series S    /    {}    /    {} FPS",
            self.cfg.resolution, self.cfg.frame_rate
        );
        let profile = format!("{scale}    /    {rt}");
        for (dy, line, color) in [
            (-2., summary, TEXT),
            (21., profile, Color32::from_rgb(222, 221, 240)),
        ] {
            p.text(
                pos2(x, y + dy * step),
                Align2::LEFT_CENTER,
                line,
                FontId::proportional(if compact { 13. } else { 14.5 }),
                color,
            );
        }
        let button = Rect::from_min_size(
            pos2(x, y + 51. * step),
            vec2(184., if compact { 42. } else { 51. }),
        );
        if self.art.primary(ui, button, "PLAY", ready, true) {
            self.save_config();
            match runner::launch_game(&self.status, &self.cfg) {
                Ok(pid) => {
                    self.toast = Some((format!("Game launched (PID {pid})"), false));
                    if self.cfg.close_on_launch {
                        ui.ctx().send_viewport_cmd(ViewportCommand::Close);
                    }
                }
                Err(e) => self.toast = Some((e, true)),
            }
        }

        let (state, tint, target, hint) = if busy {
            (
                "Task running",
                PEACH,
                Some(Tab::Compile),
                "View progress in Compile",
            )
        } else if !valid {
            (
                "Set game folder",
                PEACH,
                Some(Tab::Settings),
                "Open Settings to select your game folder",
            )
        } else if !self.status.larp_exists {
            (
                "Renderer missing",
                PEACH,
                None,
                r"Missing bin\Series-S-Renderer\Rat.exe",
            )
        } else if !self.status.fsr_dll_exists && self.cfg.upscaler == UpscalerMode::Fsr {
            (
                "FSR missing",
                PEACH,
                None,
                r"Missing bin\fsr\amd_fidelityfx_loader_dx12.dll",
            )
        } else {
            ("Ready", MINT, None, "Ready to play")
        };
        let badge = Rect::from_center_size(
            button.right_center() + vec2(if tint == MINT { 56. } else { 84. }, 0.),
            vec2(if tint == MINT { 82. } else { 138. }, 30.),
        );
        pill(p, badge, state, tint);
        if let Some(tab) = target {
            let hit = action(ui, badge, state, true).on_hover_text(hint);
            if hit.hovered() {
                p.rect_stroke(badge, 16, Stroke::new(1_f32, tint), StrokeKind::Inside);
            }
            if hit.clicked() {
                self.tab = tab;
            }
        } else {
            ui.interact(badge, ui.id().with("state"), Sense::hover())
                .on_hover_text(hint);
        }
    }

    fn play(&mut self, ui: &mut Ui) {
        let valid = self.cfg.game_dir_valid();
        let width = ui.available_width();
        let compact = ui.available_height() < 460.;
        let presets_h = if compact { 72. } else { 88. };
        let gap = ui.spacing().item_spacing.y;
        let hero_h = (ui.available_height() - presets_h - 36. - 56. - 3. * gap).max(188.);
        let (hero, _) = ui.allocate_exact_size(vec2(width, hero_h), Sense::hover());
        self.hero(ui, hero, valid);

        let (row, _) = ui.allocate_exact_size(vec2(width, 36.), Sense::hover());
        let p = ui.painter();
        p.text(
            row.left_center(),
            Align2::LEFT_CENTER,
            "Quick presets",
            bold(18.),
            TEXT,
        );
        let count = self.status.shader_replace_count;
        p.text(
            row.right_center(),
            Align2::RIGHT_CENTER,
            format!("{count} active shader replacements"),
            FontId::proportional(13.),
            MUTED,
        );
        let (row, _) = ui.allocate_exact_size(vec2(width, presets_h), Sense::hover());
        let w = (width - 30.) / 4.;
        for (i, preset) in PRESETS.iter().enumerate() {
            let r =
                Rect::from_min_size(row.min + vec2(i as f32 * (w + 10.), 0.), vec2(w, presets_h));
            if preset.show(ui, r, preset.active(&self.cfg)) {
                preset.apply(&mut self.cfg);
                self.save_config();
            }
        }
        card()
            .inner_margin(Margin::symmetric(13, 11))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.set_height(30.);
                    let (folder, _) = ui.allocate_exact_size(Vec2::splat(20.), Sense::hover());
                    glyph(ui.painter(), folder.center(), Glyph::Folder, PEACH);
                    let path = self.status.root.to_string_lossy();
                    ui.allocate_ui_with_layout(
                        vec2(ui.available_width() - 480., 26.),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            ui.add(
                                Label::new(RichText::new(path.as_ref()).size(13.).color(MUTED))
                                    .truncate(),
                            )
                            .on_hover_text(format!("Runtime folder: {path}"));
                        },
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if close_switch(ui, &mut self.cfg.close_on_launch) {
                            self.save_config();
                        }
                        ui.separator();
                        if ui.button("Open logs").clicked() {
                            runner::open_folder(&self.status.root.join("logs"));
                        }
                        if ui
                            .add_enabled(valid, Button::new("Open game folder"))
                            .clicked()
                        {
                            runner::open_folder(std::path::Path::new(
                                self.cfg.game_dir.trim().trim_matches('"'),
                            ));
                        }
                    });
                });
            });
    }

    fn compile_tab(&mut self, ui: &mut Ui) {
        let task = self.compile.lock().unwrap().clone();
        let valid = self.cfg.game_dir_valid();
        let can_start = !task.running && valid && self.status.larp_exists;
        card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                title(ui, "Shader precompilation");
                let (label, color) = match (task.running, task.exit_code) {
                    (true, _) => ("Running", SKY),
                    (_, Some(0)) => ("Complete", MINT),
                    (_, Some(_)) => ("Stopped", PEACH),
                    _ => ("Idle", MUTED),
                };
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let (r, _) = ui.allocate_exact_size(vec2(100., 26.), Sense::hover());
                    pill(ui.painter(), r, label, color);
                });
            });
            let (message, color) = if !valid {
                (
                    "Select a game folder in Settings to use these tools.".to_string(),
                    PEACH,
                )
            } else if !self.status.larp_exists {
                (
                    r"Renderer missing from bin\Series-S-Renderer.".to_string(),
                    PEACH,
                )
            } else {
                (
                    format!(
                        "Build cached shaders and pipelines.    /    {} active replacements",
                        self.status.shader_replace_count
                    ),
                    MUTED,
                )
            };
            ui.label(RichText::new(message).color(color));
            ui.add_space(3.);
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(202., 38.), Sense::hover());
                let compile = self
                    .art
                    .primary(ui, r, "Precompile shaders", can_start, false);
                let benchmark = ui
                    .add_enabled(
                        can_start,
                        Button::new("Run 7-Spot Benchmark").min_size(vec2(190., 38.)),
                    )
                    .clicked();
                if compile || benchmark {
                    self.save_config();
                    let ctx = ui.ctx().clone();
                    let repaint = move || ctx.request_repaint();
                    let result = if compile {
                        runner::start_precompile(
                            &self.status,
                            &self.cfg,
                            self.compile.clone(),
                            repaint,
                        )
                    } else {
                        runner::start_benchmark(&self.status, self.compile.clone(), repaint)
                    };
                    if let Err(e) = result {
                        self.toast = Some((e, true));
                    }
                }
                if task.running
                    && ui
                        .add(
                            Button::new(RichText::new("Cancel").color(CORAL))
                                .min_size(vec2(94., 38.)),
                        )
                        .clicked()
                {
                    runner::cancel_task(&self.compile);
                }
            });
            ui.separator();
            let fraction = task.fraction.clamp(0., 1.);
            ui.horizontal(|ui| {
                let stage = if task.stage_label.is_empty() {
                    "Awaiting task"
                } else {
                    &task.stage_label
                };
                ui.label(RichText::new(stage).size(13.5));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("{:.0}%", 100. * fraction))
                            .font(bold(13.))
                            .color(if task.exit_code == Some(0) {
                                MINT
                            } else {
                                CORAL
                            }),
                    );
                    if let Some(summary) = &task.summary {
                        ui.add(
                            Label::new(RichText::new(summary).size(12.).color(MUTED)).truncate(),
                        )
                        .on_hover_text(summary);
                    }
                });
            });
            let (track, _) = ui.allocate_exact_size(vec2(ui.available_width(), 8.), Sense::hover());
            ui.painter().rect_filled(track, 4, NIGHT);
            if fraction > 0. {
                let fill =
                    Rect::from_min_size(track.min, vec2(track.width() * fraction, track.height()));
                self.art.gradient(ui.painter(), fill, 4);
            }
        });
        card().fill(Color32::from_rgb(10, 10, 20)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let (icon, _) = ui.allocate_exact_size(Vec2::splat(18.), Sense::hover());
                glyph(ui.painter(), icon.center(), Glyph::Terminal, MINT);
                title(ui, "Live output");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.button("Open logs folder").clicked() {
                        runner::open_folder(&self.status.root.join("logs"));
                    }
                });
            });
            ui.separator();
            ScrollArea::vertical()
                .id_salt("terminal")
                .auto_shrink([false, false])
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    if task.lines.is_empty() {
                        ui.label(
                            RichText::new("Start a task to see its output here.")
                                .monospace()
                                .color(MUTED),
                        );
                    } else {
                        ui.spacing_mut().item_spacing.y = 3.;
                        for line in &task.lines {
                            let ink = if line.starts_with("===") { SKY } else { TEXT };
                            ui.add(
                                Label::new(RichText::new(line).monospace().size(12.).color(ink))
                                    .wrap(),
                            );
                        }
                    }
                });
        });
    }

    fn settings(&mut self, ui: &mut Ui) {
        let old = self.cfg.clone();
        let cfg = &mut self.cfg;
        ScrollArea::vertical()
            .id_salt("settings")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                card().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        title(ui, "Game location");
                        if cfg.game_dir_valid() {
                            ui.label(RichText::new("Game found").color(MINT).size(13.));
                        } else {
                            ui.label(
                                RichText::new(
                                    "Select a folder containing game_scarlett_master.exe",
                                )
                                .color(PEACH)
                                .size(13.),
                            );
                        }
                    });
                    ui.horizontal(|ui| {
                        let width = ui.available_width() - 114.;
                        ui.add_sized(
                            [width, 30.],
                            TextEdit::singleline(&mut cfg.game_dir)
                                .hint_text("Game folder")
                                .margin(Margin::symmetric(10, 6)),
                        );
                        if ui.add_sized([96., 30.], Button::new("Browse...")).clicked() {
                            let mut dialog = rfd::FileDialog::new().set_title("Select Game Folder");
                            if !cfg.game_dir.is_empty() {
                                dialog =
                                    dialog.set_directory(cfg.game_dir.trim().trim_matches('"'));
                            }
                            if let Some(folder) = dialog.pick_folder() {
                                cfg.game_dir = folder.to_string_lossy().into_owned();
                            }
                        }
                    });
                });
                ui.columns(2, |columns| {
                    card().show(&mut columns[0], |ui| {
                        ui.set_width(ui.available_width());
                        title(ui, "Display");
                        ui.separator();
                        choice(
                            ui,
                            "Resolution",
                            &mut cfg.resolution,
                            [
                                "1280x720",
                                "1664x936",
                                "1920x1080",
                                "2560x1440",
                                "3840x2160",
                            ]
                            .map(String::from),
                            String::clone,
                        );
                        choice(
                            ui,
                            "Frame rate cap",
                            &mut cfg.frame_rate,
                            [30, 40, 60, 120, 240],
                            |v| format!("{v} FPS"),
                        );
                        ui.horizontal_wrapped(|ui| {
                            ui.checkbox(&mut cfg.frame_gen, "FSR Frame Generation");
                            ui.checkbox(&mut cfg.anti_lag_2, "AMD Anti-Lag 2");
                        });
                    });
                    card().show(&mut columns[1], |ui| {
                        ui.set_width(ui.available_width());
                        title(ui, "Upscaling");
                        ui.separator();
                        choice(
                            ui,
                            "Upscaler",
                            &mut cfg.upscaler,
                            [UpscalerMode::Fsr, UpscalerMode::Off],
                            |m| m.label().into(),
                        );
                        if cfg.upscaler == UpscalerMode::Fsr {
                            choice(ui, "FSR scale", &mut cfg.fsr_scale, FsrScale::ALL, |s| {
                                s.label().into()
                            });
                            choice(
                                ui,
                                "FSR version",
                                &mut cfg.fsr_version,
                                ["3.1.6", "4.1.2", "default"].map(String::from),
                                String::clone,
                            );
                        } else {
                            ui.label(RichText::new("Rendering at native resolution.").color(MUTED));
                        }
                    });
                });
                card().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        title(ui, "Graphics & RDNA tuning");
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui
                                .button(RichText::new("Auto-Detect for My GPU").color(MINT))
                                .clicked()
                            {
                                cfg.apply_recommended_for_gpu(&self.status.gpu);
                                self.toast = Some((
                                    format!("Applied defaults for {}", self.status.gpu.name),
                                    false,
                                ));
                            }
                        });
                    });
                    ui.separator();
                    ui.horizontal_wrapped(|ui| {
                        ui.checkbox(&mut cfg.ray_tracing, "Hardware ray tracing")
                            .on_hover_text(
                                "When off, use RDNA2 screen-space lighting and reflections.",
                            );
                        if !cfg.ray_tracing {
                            ui.checkbox(&mut cfg.reflection_fix, "Per-ray depth reflection fix")
                                .on_hover_text(
                                    "Correct white indoor glass, floors, eyes and sunglasses.",
                                );
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.checkbox(&mut cfg.stream_budget_custom, "Custom stream budget (MB)");
                        if cfg.stream_budget_custom {
                            ui.add(Slider::new(&mut cfg.stream_budget_mb, 1500..=3977));
                        } else {
                            ui.label(RichText::new("Managed by renderer").size(13.).color(MUTED));
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Recording workers");
                        ComboBox::from_id_salt("workers")
                            .width(85.)
                            .selected_text(&cfg.recording_workers)
                            .show_ui(ui, |ui| {
                                for w in ["8", "6", "5", "auto"] {
                                    ui.selectable_value(&mut cfg.recording_workers, w.into(), w);
                                }
                            });
                        ui.checkbox(&mut cfg.gpu_timing, "GPU pass timing")
                            .on_hover_text("LARP_CARD_TIMES");
                    });
                    ui.separator();
                    ui.horizontal_wrapped(|ui| {
                        ui.checkbox(&mut cfg.trainer, "Trainer compatibility")
                            .on_hover_text(
                                "Enables LARP_TRAINER controller-hold support. Built-in F9/F10 overlays always work.",
                            );
                        ui.checkbox(&mut cfg.skip_intro, "Skip intro");
                        ui.checkbox(&mut cfg.close_on_launch, "Close launcher on Play");
                    });
                });
                ui.collapsing("Montserrat font license", |ui| {
                    ui.label(include_str!("../assets/OFL.txt"));
                });
            });
        if old != self.cfg {
            self.save_config();
        }
    }

    fn render(&mut self, ctx: &Context) {
        #[cfg(feature = "bootstrap")]
        if let Some(setup) = &mut self.setup {
            if setup.show(ctx, &self.art) {
                self.status = probe_runtime();
                self.cfg = LauncherConfig::load(&self.status.root, &self.status.gpu);
                self.tab = Tab::Settings;
                self.setup = None;
                self.toast = Some(("Runtime installed. Choose your game folder to continue.".into(), false));
                ctx.request_repaint();
            }
            return;
        }
        TopBottomPanel::top("header")
            .frame(Frame::NONE)
            .show(ctx, |ui| self.header(ui));
        if let Some((msg, error)) = &self.toast {
            let mut dismiss = false;
            TopBottomPanel::bottom("notice")
                .frame(
                    Frame::new()
                        .fill(PANEL)
                        .inner_margin(Margin::symmetric(18, 4)),
                )
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.add_sized(
                            [ui.available_width() - 105., 26.],
                            Label::new(RichText::new(msg).color(if *error { PEACH } else { MINT }))
                                .truncate(),
                        )
                        .on_hover_text(msg);
                        dismiss = ui.button("Dismiss").clicked();
                    });
                });
            if dismiss {
                self.toast = None;
            }
        }
        CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(NIGHT)
                    .inner_margin(Margin::symmetric(18, 15)),
            )
            .show(ctx, |ui| {
                self.art
                    .background(ui.painter(), ui.max_rect().expand2(vec2(18., 15.)));
                match self.tab {
                    Tab::Play => self.play(ui),
                    Tab::Compile => self.compile_tab(ui),
                    Tab::Settings => self.settings(ui),
                }
            });
    }
}

fn close_switch(ui: &mut Ui, enabled: &mut bool) -> bool {
    let label = "Close launcher on Play";
    let (r, response) = ui.allocate_exact_size(vec2(195., 28.), Sense::click());
    let response = response
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text("Release launcher memory when the game starts");
    if response.clicked() {
        *enabled = !*enabled;
    }
    response.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, true, *enabled, label));
    let p = ui.painter();
    let track = Rect::from_center_size(r.right_center() - vec2(19., 0.), vec2(38., 21.));
    p.text(
        track.left_center() - vec2(10., 0.),
        Align2::RIGHT_CENTER,
        label,
        FontId::proportional(14.),
        TEXT,
    );
    p.rect_filled(track, 11, if *enabled { CORAL } else { EDGE });
    if response.hovered() || response.has_focus() {
        p.rect_stroke(
            track.expand(2.),
            12,
            Stroke::new(1_f32, TEXT),
            StrokeKind::Outside,
        );
    }
    let knob = track.center() + vec2(if *enabled { 8.5 } else { -8.5 }, 0.);
    p.circle_filled(knob, 8., Color32::WHITE);
    response.clicked()
}

fn choice<T: PartialEq>(
    ui: &mut Ui,
    label: &str,
    current: &mut T,
    options: impl IntoIterator<Item = T>,
    name: impl Fn(&T) -> String,
) {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ComboBox::from_id_salt(label)
                .width(192.)
                .selected_text(name(current))
                .show_ui(ui, |ui| {
                    for value in options {
                        let text = name(&value);
                        ui.selectable_value(current, value, text);
                    }
                });
        });
    });
}

impl eframe::App for LauncherApp {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.render(ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detect::GpuInfo;

    #[test]
    fn presets_match_only_the_settings_they_apply() {
        let mut cfg = LauncherConfig {
            resolution: "2560x1440".into(),
            ..Default::default()
        };
        assert!(!PRESETS.iter().any(|preset| preset.active(&cfg)));
        for preset in &PRESETS {
            let previous = cfg.clone();
            preset.apply(&mut cfg);
            assert!(preset.active(&cfg));
            assert_eq!(PRESETS.iter().filter(|p| p.active(&cfg)).count(), 1);
            if preset.scale.is_none() {
                assert_eq!(
                    cfg,
                    LauncherConfig {
                        ray_tracing: true,
                        ..previous
                    }
                );
            }
        }
    }

    fn fixture(ctx: &Context) -> LauncherApp {
        LauncherApp {
            tab: Tab::Play,
            art: Art::load(ctx, icon()),
            status: RuntimeStatus {
                root: "target/launcher-ui-test".into(),
                larp_exe: Default::default(),
                larp_exists: true,
                fsr_dll_exists: true,
                shader_replace_count: 28,
                gpu: GpuInfo {
                    name: "AMD Radeon RX 6600".into(),
                    vendor_id: 0x1002,
                    vram_mb: 8192,
                    ..Default::default()
                },
            },
            cfg: LauncherConfig::default(),
            compile: Default::default(),
            toast: None,
            #[cfg(feature = "bootstrap")]
            setup: None,
        }
    }

    fn input(size: Vec2, scale: f32) -> RawInput {
        let mut raw = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
            ..Default::default()
        };
        raw.viewports
            .get_mut(&ViewportId::ROOT)
            .unwrap()
            .native_pixels_per_point = Some(scale);
        raw
    }

    #[test]
    fn header_clicks_navigate_without_starting_a_task() {
        let ctx = Context::default();
        let mut app = fixture(&ctx);
        let frame = || input(vec2(780., 500.), 1.25);
        let _ = ctx.run(frame(), |ctx| app.render(ctx));
        for (x, expected) in [
            (380., Tab::Compile),
            (495., Tab::Settings),
            (266., Tab::Play),
        ] {
            let pos = pos2(x, 30.);
            for pressed in [true, false] {
                let mut raw = frame();
                raw.events = vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    },
                ];
                let _ = ctx.run(raw, |ctx| app.render(ctx));
            }
            assert_eq!(app.tab, expected);
            assert!(!app.compile.lock().unwrap().running);
        }
    }

    #[test]
    fn layout_at_supported_window_sizes_and_scales() {
        let ctx = Context::default();
        let mut app = fixture(&ctx);
        for size in [vec2(920., 600.), vec2(780., 500.)] {
            for scale in [1., 1.25, 1.5] {
                for tab in [Tab::Play, Tab::Compile, Tab::Settings] {
                    app.tab = tab;
                    let out = ctx.run(input(size, scale), |ctx| app.render(ctx));
                    assert_eq!(out.pixels_per_point, scale);
                    assert!(!out.shapes.is_empty());
                    for clipped in out.shapes {
                        if let Shape::Text(t) = clipped.shape {
                            if t.galley.text().trim().is_empty() {
                                continue;
                            }
                            let rect = t.visual_bounding_rect();
                            assert!(
                                rect.left() >= -1. && rect.right() <= size.x + 1.,
                                "{tab:?} at {size:?} / {scale}: {:?} {rect:?}",
                                t.galley.text()
                            );
                            if tab != Tab::Settings {
                                assert!(
                                    rect.bottom() <= size.y + 1.,
                                    "{tab:?}: {:?} {rect:?}",
                                    t.galley.text()
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}
