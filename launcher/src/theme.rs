use eframe::egui::*;

pub const NIGHT: Color32 = Color32::from_rgb(12, 12, 24);
pub const GLASS: Color32 = Color32::from_rgba_premultiplied(25, 25, 43, 232);
pub const PANEL: Color32 = Color32::from_rgb(36, 36, 57);
pub const EDGE: Color32 = Color32::from_rgb(59, 59, 84);
pub const TEXT: Color32 = Color32::from_rgb(248, 247, 255);
pub const MUTED: Color32 = Color32::from_rgb(185, 185, 209);
pub const CORAL: Color32 = Color32::from_rgb(255, 104, 112);
pub const PEACH: Color32 = Color32::from_rgb(255, 175, 117);
pub const MINT: Color32 = Color32::from_rgb(71, 233, 202);
pub const SKY: Color32 = Color32::from_rgb(106, 207, 255);
pub const LILAC: Color32 = Color32::from_rgb(193, 149, 255);
const UV: Rect = Rect::from_min_max(pos2(0., 0.), pos2(1., 1.));

fn banner_uv(card_aspect: f32, image_aspect: f32) -> Rect {
    let ratio = card_aspect / image_aspect;
    let size = vec2(ratio.min(1.), ratio.recip().min(1.));
    // Keep the sun at the same relative position as the card changes shape.
    let sun = pos2(0.62, 0.64);
    Rect::from_min_size(sun - sun.to_vec2() * size, size)
}

pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("Montserrat".into()))
}

pub fn icon() -> IconData {
    let image = image::load_from_memory(include_bytes!("../assets/app_icon.png"))
        .expect("embedded icon")
        .into_rgba8();
    IconData {
        width: image.width(),
        height: image.height(),
        rgba: image.into_raw(),
    }
}

pub struct Art {
    pub emblem: TextureHandle,
    hero: TextureHandle,
    scrim: TextureHandle,
    accent: TextureHandle,
    backdrop: TextureHandle,
}

impl Art {
    pub fn load(ctx: &Context, icon: IconData) -> Self {
        let mut fonts = FontDefinitions::default();
        fonts.font_data.insert(
            "Montserrat".into(),
            FontData::from_static(include_bytes!("../assets/Montserrat-Bold.ttf")).into(),
        );
        fonts.families.insert(
            bold(14.).family,
            vec!["Montserrat".into(), "Ubuntu-Light".into()],
        );
        ctx.set_fonts(fonts);
        let mut v = Visuals::dark();
        v.window_fill = PANEL;
        v.panel_fill = NIGHT;
        v.extreme_bg_color = NIGHT;
        v.override_text_color = Some(TEXT);
        v.widgets.noninteractive.bg_stroke = Stroke::new(1_f32, EDGE);
        for (style, fill) in [
            (&mut v.widgets.inactive, PANEL),
            (&mut v.widgets.hovered, Color32::from_rgb(54, 51, 79)),
            (&mut v.widgets.active, Color32::from_rgb(90, 43, 69)),
        ] {
            style.bg_fill = fill;
            style.weak_bg_fill = fill;
            style.corner_radius = 6.into();
            style.bg_stroke = Stroke::new(1_f32, EDGE);
            style.fg_stroke = Stroke::new(1.6_f32, TEXT);
        }
        v.widgets.active.bg_stroke.color = CORAL;
        v.selection.bg_fill = Color32::from_rgb(157, 41, 79);
        v.selection.stroke = Stroke::new(1.5_f32, TEXT);
        ctx.set_visuals(v);
        ctx.style_mut(|s| {
            s.spacing.item_spacing = vec2(10., 8.);
            s.spacing.button_padding = vec2(12., 6.);
            s.spacing.interact_size.y = 26.;
            s.text_styles
                .insert(TextStyle::Body, FontId::proportional(14.));
            s.text_styles
                .insert(TextStyle::Button, FontId::proportional(14.));
        });

        let banner = image::load_from_memory(include_bytes!("../assets/hero_banner.jpg"))
            .expect("embedded banner")
            .into_rgb8();
        let texture =
            |name, image: ColorImage| ctx.load_texture(name, image, TextureOptions::LINEAR);
        let strip = |name, pixels: Vec<Color32>| {
            texture(
                name,
                ColorImage {
                    size: [pixels.len(), 1],
                    pixels,
                },
            )
        };
        Self {
            emblem: texture(
                "emblem",
                ColorImage::from_rgba_unmultiplied(
                    [icon.width as usize, icon.height as usize],
                    &icon.rgba,
                ),
            ),
            hero: texture(
                "coast",
                ColorImage::from_rgb([banner.width() as usize, banner.height() as usize], &banner),
            ),
            // Linear filtering interpolates these stops across the rounded image.
            scrim: strip(
                "sunset fade",
                [246, 237, 225, 209, 191, 157, 59, 0, 0, 0, 0, 0]
                    .map(|a| Color32::from_rgba_unmultiplied(9, 9, 24, a))
                    .to_vec(),
            ),
            accent: strip(
                "crimson",
                vec![
                    Color32::from_rgb(221, 15, 67),
                    Color32::from_rgb(250, 47, 74),
                    Color32::from_rgb(255, 99, 81),
                ],
            ),
            backdrop: texture(
                "dusk",
                ColorImage {
                    size: [2, 2],
                    pixels: vec![
                        Color32::from_rgb(23, 22, 44),
                        Color32::from_rgb(20, 18, 37),
                        Color32::from_rgb(27, 16, 32),
                        NIGHT,
                    ],
                },
            ),
        }
    }

    pub fn background(&self, p: &Painter, r: Rect) {
        p.image(self.backdrop.id(), r, UV, Color32::WHITE);
    }

    pub fn banner(&self, p: &Painter, r: Rect) {
        let crop = banner_uv(r.aspect_ratio(), self.hero.aspect_ratio());
        for (texture, uv) in [(&self.hero, crop), (&self.scrim, UV)] {
            p.add(epaint::RectShape::filled(r, 14, Color32::WHITE).with_texture(texture.id(), uv));
        }
        p.rect_stroke(
            r,
            14,
            Stroke::new(1_f32, Color32::from_white_alpha(43)),
            StrokeKind::Inside,
        );
    }

    pub fn gradient(&self, p: &Painter, r: Rect, radius: u8) {
        p.add(
            epaint::RectShape::filled(r, radius, Color32::WHITE).with_texture(self.accent.id(), UV),
        );
    }

    pub fn primary(&self, ui: &Ui, r: Rect, label: &str, enabled: bool, play: bool) -> bool {
        let response = action(ui, r, label, enabled);
        let p = ui.painter();
        if enabled {
            p.add(
                epaint::RectShape::filled(
                    r.translate(vec2(0., 3.)),
                    10,
                    Color32::from_rgba_unmultiplied(254, 30, 78, 62),
                )
                .with_blur_width(14.),
            );
            self.gradient(p, r, 9);
            if response.is_pointer_button_down_on() {
                p.rect_filled(r, 9, Color32::from_black_alpha(32));
            } else if response.hovered() {
                p.rect_filled(r, 9, Color32::from_white_alpha(27));
            }
        } else {
            p.rect_filled(r, 9, Color32::from_rgb(71, 43, 64));
        }
        p.rect_stroke(
            r,
            9,
            Stroke::new(1_f32, Color32::from_white_alpha(60)),
            StrokeKind::Inside,
        );
        let ink = if enabled { Color32::WHITE } else { MUTED };
        if play {
            triangle(p, r.center() - vec2(40., 0.), ink);
        }
        p.text(
            r.center() + vec2(if play { 11. } else { 0. }, 0.),
            Align2::CENTER_CENTER,
            label,
            bold(if play { 19. } else { 14. }),
            ink,
        );
        enabled && response.clicked()
    }
}

pub fn action(ui: &Ui, r: Rect, label: &str, enabled: bool) -> Response {
    let response = ui.interact(
        r,
        ui.id().with(label),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, label));
    if response.has_focus() {
        ui.painter().rect_stroke(
            r.expand(2.),
            10,
            Stroke::new(1.5_f32, SKY),
            StrokeKind::Outside,
        );
    }
    if enabled {
        response.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        response
    }
}

pub fn card() -> Frame {
    Frame::new()
        .fill(GLASS)
        .corner_radius(12)
        .stroke(Stroke::new(1_f32, EDGE))
        .inner_margin(Margin::symmetric(16, 13))
}

pub fn title(ui: &mut Ui, label: &str) {
    ui.label(RichText::new(label).font(bold(16.)));
}

pub fn pill(p: &Painter, r: Rect, label: &str, color: Color32) {
    p.rect_filled(r, 16, NIGHT.gamma_multiply(0.86));
    p.rect_stroke(
        r,
        16,
        Stroke::new(1_f32, color.gamma_multiply(0.28)),
        StrokeKind::Inside,
    );
    p.circle_filled(r.left_center() + vec2(14., 0.), 3.5, color);
    p.text(
        r.center() + vec2(5., 0.),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(13.),
        color,
    );
}

fn triangle(p: &Painter, c: Pos2, color: Color32) {
    p.add(Shape::convex_polygon(
        vec![c + vec2(-5., -8.), c + vec2(8., 0.), c + vec2(-5., 8.)],
        color,
        Stroke::NONE,
    ));
}

#[derive(Clone, Copy)]
pub enum Glyph {
    Play,
    Code,
    Settings,
    Display,
    Layers,
    Gauge,
    Rays,
    Check,
    Folder,
    Terminal,
}

pub fn glyph(p: &Painter, c: Pos2, icon: Glyph, color: Color32) {
    let pen = Stroke::new(1.7_f32, color);
    let line = |points: &[(f32, f32)]| {
        p.add(Shape::line(
            points.iter().map(|&(x, y)| c + vec2(x, y)).collect(),
            pen,
        ));
    };
    match icon {
        Glyph::Play => line(&[(-5., -7.), (7., 0.), (-5., 7.), (-5., -7.)]),
        Glyph::Code => {
            line(&[(-5., -5.), (-10., 0.), (-5., 5.)]);
            line(&[(2., -8.), (-2., 8.)]);
            line(&[(5., -5.), (10., 0.), (5., 5.)]);
        }
        Glyph::Settings => {
            for (y, x) in [(-5., -3.), (4., 3.)] {
                line(&[(-8., y), (x - 3., y)]);
                line(&[(x + 3., y), (8., y)]);
                p.circle_stroke(c + vec2(x, y), 2.6, pen);
            }
        }
        Glyph::Display => {
            p.rect_stroke(
                Rect::from_center_size(c - vec2(0., 2.), vec2(20., 14.)),
                3,
                pen,
                StrokeKind::Middle,
            );
            line(&[(0., 5.), (0., 9.)]);
            line(&[(-5., 9.), (5., 9.)]);
        }
        Glyph::Layers => {
            line(&[(0., -9.), (10., -4.), (0., 1.), (-10., -4.), (0., -9.)]);
            for y in [0., 4.] {
                line(&[(-10., y), (0., 5. + y), (10., y)]);
            }
        }
        Glyph::Gauge => {
            p.add(Shape::line(
                (0..=24)
                    .map(|i| c + Vec2::angled(2.55 + i as f32 * 0.18) * 10.)
                    .collect(),
                pen,
            ));
            line(&[(0., 0.), (5., -5.)]);
            p.circle_filled(c, 2., color);
        }
        Glyph::Rays => {
            for i in 0..8 {
                let v = Vec2::angled(i as f32 * std::f32::consts::FRAC_PI_4);
                p.line_segment([c + v * 5., c + v * 10.], pen);
            }
            p.circle_stroke(c, 2., pen);
        }
        Glyph::Check => line(&[(-4., 0.), (-1., 3.), (5., -3.)]),
        Glyph::Folder => line(&[
            (-9., 7.),
            (-9., -7.),
            (-2., -7.),
            (1., -4.),
            (9., -4.),
            (9., 7.),
            (-9., 7.),
        ]),
        Glyph::Terminal => {
            line(&[(-8., -6.), (-2., 0.), (-8., 6.)]);
            line(&[(0., 6.), (8., 6.)]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn banner_covers_card_without_stretching_or_moving_the_sun() {
        let sun = pos2(0.62, 0.64);
        for aspect in [1.5, 3., 5.] {
            let crop = banner_uv(aspect, 3.);
            assert!(UV.contains_rect(crop));
            assert!(crop.width() == 1. || crop.height() == 1.);
            assert!((crop.aspect_ratio() * 3. - aspect).abs() < 1e-5);
            assert!(crop.lerp_inside(sun.to_vec2()).distance(sun) < 1e-5);
        }
    }
}
