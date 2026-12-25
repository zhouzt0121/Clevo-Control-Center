//! COUI-Kit (ColorOS 17 "凝光视效") inspired visual components implemented in pure Rust + egui.
//! Reference design parameters sourced from ItosEO/COUI-Kit (MPL-2.0):
//! - Native accent: Day #0080FF / Night #1A8CFF
//! - Group shape: 24px smooth rounded; SegmentedControl: 40px high / 4px pad, capsule indicator
//! - Switch: 44x24 track, 18px thumb, 3px padding
//! - Lighting: contour rim light + inner glow + pointer tracking spotlight (start->end radius)
//! - Motion: press rebound / spring easing (overshoot)

#![allow(dead_code)]

use eframe::egui;
use egui::epaint::{CornerRadius, Mesh, Shadow, StrokeKind};
use egui::{vec2, Color32, Id, Pos2, Rect, Sense, Stroke, Ui};

#[derive(Clone, Copy)]
pub struct Palette {
    pub dark: bool,
    pub accent: Color32,
    pub bg: Color32,
    pub card: Color32,
    pub surface: Color32,
    pub text: Color32,
    pub text2: Color32,
    pub divider: Color32,
    pub seg_track: Color32,
    pub seg_ind: Color32,
    pub inactive_track: Color32,
    pub hover_fill: Color32,
}

pub const DAY_BLUE: u32 = 0x0080FF;
pub const NIGHT_BLUE: u32 = 0x1A8CFF;

impl Palette {
    pub fn new(dark: bool) -> Self {
        Self::with_accent(dark, if dark { NIGHT_BLUE } else { DAY_BLUE })
    }

    pub fn with_accent(dark: bool, accent_rgb: u32) -> Self {
        let accent = Color32::from_rgb(
            ((accent_rgb >> 16) & 0xFF) as u8,
            ((accent_rgb >> 8) & 0xFF) as u8,
            (accent_rgb & 0xFF) as u8,
        );
        if dark {
            Self {
                dark: true,
                accent,
                bg: Color32::from_rgb(0x00, 0x00, 0x00),
                card: Color32::from_rgb(0x1C, 0x1C, 0x1E),
                surface: Color32::from_rgb(0x1E, 0x1E, 0x1E),
                text: Color32::from_rgba_unmultiplied(255, 255, 255, 230), // 0xE6
                text2: Color32::from_rgba_unmultiplied(255, 255, 255, 138), // 0x8A
                divider: Color32::from_rgba_unmultiplied(255, 255, 255, 26),
                seg_track: Color32::from_rgb(0x14, 0x14, 0x17),
                seg_ind: Color32::from_rgb(0x46, 0x4D, 0x5E),
                inactive_track: Color32::from_rgb(0x3A, 0x3A, 0x42),
                hover_fill: Color32::from_rgba_unmultiplied(255, 255, 255, 14),
            }
        } else {
            Self {
                dark: false,
                accent,
                bg: Color32::from_rgb(0xF0, 0xF1, 0xF2),
                card: Color32::from_rgba_unmultiplied(255, 255, 255, 248),
                surface: Color32::from_rgb(0xFF, 0xFF, 0xFF),
                text: Color32::from_rgba_unmultiplied(0, 0, 0, 230),
                text2: Color32::from_rgba_unmultiplied(0, 0, 0, 158),
                divider: Color32::from_rgba_unmultiplied(0, 0, 0, 24),
                seg_track: Color32::from_rgba_unmultiplied(0, 0, 0, 16), // 0x0F000000
                seg_ind: Color32::from_rgba_unmultiplied(255, 255, 255, 230), // 0xB2FFFFFF approx
                inactive_track: Color32::from_rgba_unmultiplied(0, 0, 0, 41), // 0x29000000
                hover_fill: Color32::from_rgba_unmultiplied(0, 0, 0, 10),
            }
        }
    }
}

pub fn shadow(dark: bool) -> Shadow {
    if dark {
        Shadow { offset: [0, 5], blur: 22, spread: 0, color: Color32::from_rgba_unmultiplied(0, 0, 0, 110) }
    } else {
        Shadow { offset: [0, 4], blur: 18, spread: 0, color: Color32::from_rgba_unmultiplied(15, 23, 42, 22) }
    }
}

/// Soft multi-ring radial gradient glow (Gaussian-like falloff) painted as triangle fans.
pub fn radial_glow(painter: &egui::Painter, center: Pos2, radius: f32, color: Color32, max_alpha: f32) {
    if radius <= 1.0 || max_alpha <= 0.003 {
        return;
    }
    // Non-overlapping fan + strip mesh (each pixel covered exactly once -> no additive alpha buildup).
    // 3 rings of alpha falloff for a smooth soft radial gradient without inner-triangle AA fringe dominance.
    let segs = 48u32;
    let [r, g, b, _] = color.to_array();
    let col = |a: f32| Color32::from_rgba_unmultiplied(r, g, b, (a.clamp(0.0, 1.0) * 255.0).round() as u8);
    let mut mesh = Mesh::default();
    // Center (full alpha)
    mesh.colored_vertex(center, col(max_alpha));
    // Ring 1 at 0.45r, alpha 0.55
    for s in 0..segs {
        let ang = std::f32::consts::TAU * s as f32 / segs as f32;
        mesh.colored_vertex(Pos2::new(center.x + radius * 0.45 * ang.cos(), center.y + radius * 0.45 * ang.sin()), col(max_alpha * 0.55));
    }
    // Ring 2 at 1.0r, alpha 0.0
    for s in 0..segs {
        let ang = std::f32::consts::TAU * s as f32 / segs as f32;
        mesh.colored_vertex(Pos2::new(center.x + radius * ang.cos(), center.y + radius * ang.sin()), col(0.0));
    }
    for s in 0..segs {
        let sn = (s + 1) % segs;
        // Fan triangles from center to ring 1
        mesh.add_triangle(0, 1 + s, 1 + sn);
        // Non-overlapping quads between ring 1 and ring 2 (split into 2 triangles)
        let i0 = 1 + s;
        let i1 = 1 + sn;
        let o0 = 1 + segs + s;
        let o1 = 1 + segs + sn;
        mesh.add_triangle(i0, o0, i1);
        mesh.add_triangle(i1, o0, o1);
    }
    painter.add(mesh);
}

/// Paint page background + gentle ColorOS ambient color wash.
pub fn paint_background(ui: &Ui, pal: &Palette) {
    let rect = ui.ctx().screen_rect();
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::ZERO, pal.bg);
    radial_glow(painter, Pos2::new(rect.left() + rect.width() * 0.08, rect.top() + rect.height() * 0.06), 380.0, pal.accent, if pal.dark { 0.035 } else { 0.06 });
    radial_glow(painter, Pos2::new(rect.right() - rect.width() * 0.05, rect.bottom() - rect.height() * 0.08), 420.0, Color32::from_rgb(0x00, 0xBD, 0x13), if pal.dark { 0.035 } else { 0.06 });
    radial_glow(painter, Pos2::new(rect.right() - rect.width() * 0.25, rect.top() + 40.0), 320.0, Color32::from_rgb(0xFF, 0xB2, 0x00), if pal.dark { 0.025 } else { 0.04 });
}

fn draw_contour(painter: &egui::Painter, rect: Rect, radius: u8, dark: bool, enabled: bool) {
    if enabled {
        // Rim highlight
        let rim = if dark { Color32::from_rgba_unmultiplied(255, 255, 255, 38) } else { Color32::from_rgba_unmultiplied(255, 255, 255, 210) };
        painter.rect_stroke(rect.shrink(0.5), CornerRadius::same(radius), Stroke::new(1.0_f32, rim), StrokeKind::Inside);
        // Outer subtle separation border
        let outer = if dark { Color32::from_rgba_unmultiplied(0, 0, 0, 60) } else { Color32::from_rgba_unmultiplied(0, 0, 0, 14) };
        painter.rect_stroke(rect, CornerRadius::same(radius), Stroke::new(1.0_f32, outer), StrokeKind::Outside);
        // Top inner glow line
        let glow = if dark { Color32::from_rgba_unmultiplied(255, 255, 255, 32) } else { Color32::from_rgba_unmultiplied(255, 255, 255, 160) };
        painter.line_segment([Pos2::new(rect.left() + 18.0, rect.top() + 1.5), Pos2::new(rect.right() - 18.0, rect.top() + 1.5)], Stroke::new(1.2_f32, glow));
    } else {
        let border = if dark { Color32::from_rgba_unmultiplied(255, 255, 255, 20) } else { Color32::from_rgba_unmultiplied(0, 0, 0, 18) };
        painter.rect_stroke(rect.shrink(0.5), CornerRadius::same(radius), Stroke::new(1.0_f32, border), StrokeKind::Inside);
    }
}

#[derive(Clone, Copy)]
struct SpotState {
    x: f32,
    y: f32,
    radius: f32,
    alpha: f32,
}

/// Draw contour light + pointer tracking spotlight glow on a finished card rect.
pub fn draw_lighting(ui: &Ui, id: Id, rect: Rect, pal: &Palette, contour_on: bool, spot_on: bool) {
    let painter = ui.painter();
    draw_contour(painter, rect, 24, pal.dark, contour_on);
    if !spot_on {
        return;
    }
    let ptr = ui.input(|i| i.pointer.hover_pos());
    let inside = ptr.map(|p| rect.contains(p)).unwrap_or(false);
    let press = ui.input(|i| i.pointer.any_down());

    let mut st = ui.ctx().data_mut(|d| {
        *d.get_temp_mut_or_insert_with::<SpotState>(id, || SpotState {
            x: ptr.map(|p| p.x).unwrap_or(rect.center().x),
            y: ptr.map(|p| p.y).unwrap_or(rect.center().y),
            radius: 40.0,
            alpha: 0.0,
        })
    });
    if let Some(p) = ptr {
        if inside {
            st.x += (p.x - st.x) * 0.35;
            st.y += (p.y - st.y) * 0.35;
        }
    }
    let target_r = if inside { if press { 260.0 } else { 200.0 } } else { 40.0 };
    let target_a = if inside { if press { 0.10 } else { 0.07 } } else { 0.0 };
    st.radius += (target_r - st.radius) * 0.22;
    st.alpha += (target_a - st.alpha) * 0.22;
    let val = st;
    ui.ctx().data_mut(|d| d.insert_temp(id, val));

    if val.alpha > 0.004 {
        let p = ui.painter_at(rect.shrink(1.0));
        let col = if pal.dark { Color32::WHITE } else { pal.accent };
        radial_glow(&p, Pos2::new(val.x, val.y), val.radius, col, val.alpha);
    }
}

/// COUI Group: smooth 24px rounded card with optional title above & footer below.
pub fn group(ui: &mut Ui, pal: &Palette, title: Option<&str>, footer: Option<&str>, contour_on: bool, spot_on: bool, add_contents: impl FnOnce(&mut Ui)) {
    if let Some(t) = title {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.add_space(18.0);
            ui.label(egui::RichText::new(t).size(13.0).color(pal.text2));
        });
        ui.add_space(4.0);
    } else {
        ui.add_space(10.0);
    }

    let frame = egui::Frame::new()
        .fill(pal.card)
        .corner_radius(CornerRadius::same(24))
        .shadow(shadow(pal.dark))
        .inner_margin(egui::Margin::symmetric(16, 4));

    let resp = frame.show(ui, |ui| {
        ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
            add_contents(ui);
        });
    });
    let id = Id::new(("group_card", resp.response.rect.left() as i32, resp.response.rect.top() as i32));
    draw_lighting(ui, id, resp.response.rect, pal, contour_on, spot_on);

    if let Some(f) = footer {
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.add_space(18.0);
            ui.label(egui::RichText::new(f).size(12.0).color(pal.text2));
        });
        ui.add_space(4.0);
    }
    ui.add_space(10.0);
}

pub fn divider(ui: &mut Ui, pal: &Palette) {
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(w, 1.0), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::ZERO, pal.divider);
    ui.add_space(1.0);
}

/// COUI Spring rebound easing (overshoot approximating bounce=0.3).
pub fn ease_spring(t: f32) -> f32 {
    if t <= 0.0 { return 0.0; }
    if t >= 1.0 { return 1.0; }
    let c1 = 1.35;
    let c3 = c1 + 1.0;
    1.0 + c3 * (t - 1.0).powi(3) + c1 * (t - 1.0).powi(2)
}

pub fn ease_out_cubic(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

/// COUI Switch row (44x24 track, 18px thumb) — whole row clickable with hover capsule.
pub fn switch_row(ui: &mut Ui, id: &str, label: &str, desc: Option<&str>, checked: &mut bool, pal: &Palette) -> bool {
    let width = ui.available_width();
    let h = if desc.is_some() { 66.0 } else { 52.0 };
    let (rect, resp) = ui.allocate_exact_size(vec2(width, h), Sense::click());
    let p = ui.painter();

    if resp.hovered() {
        p.rect_filled(rect.shrink2(vec2(0.0, 2.0)), CornerRadius::same(16), pal.hover_fill);
    }
    let press_anim = ui.ctx().animate_bool_with_time_and_easing(Id::new(id).with("press"), resp.is_pointer_button_down_on(), 0.3, ease_spring);

    let tx = rect.left() + 12.0;
    if let Some(d) = desc {
        p.text(Pos2::new(tx, rect.top() + 19.0), egui::Align2::LEFT_CENTER, label, egui::FontId::new(15.0, egui::FontFamily::Proportional), pal.text);
        p.text(Pos2::new(tx, rect.bottom() - 19.0), egui::Align2::LEFT_CENTER, d, egui::FontId::new(12.0, egui::FontFamily::Proportional), pal.text2);
    } else {
        p.text(Pos2::new(tx, rect.center().y), egui::Align2::LEFT_CENTER, label, egui::FontId::new(15.0, egui::FontFamily::Proportional), pal.text);
    }

    // Switch geometry
    let sw_w = 44.0f32;
    let sw_h = 24.0f32;
    let cx = rect.right() - sw_w / 2.0 - 12.0;
    let cy = rect.center().y;
    let scale = 1.0 - 0.06 * press_anim;
    let track_rect = Rect::from_center_size(Pos2::new(cx, cy), vec2(sw_w, sw_h) * scale);

    let anim = ui.ctx().animate_bool_with_time_and_easing(Id::new(id).with("sw"), *checked, 0.32, ease_spring);
    let track_col = blend_color(pal.inactive_track, pal.accent, anim.clamp(0.0, 1.0));
    p.rect_filled(track_rect, CornerRadius::same(255), track_col);

    let thumb_r = 9.0 * (scale + 0.08 * press_anim);
    let travel = (sw_w - 3.0 * 2.0 - thumb_r * 2.0).max(0.0);
    let tx_thumb = (track_rect.left() + 3.0 + thumb_r) + travel * anim;
    // Soft shadow for thumb
    p.circle_filled(Pos2::new(tx_thumb, cy + 1.0), thumb_r + 1.2, Color32::from_rgba_unmultiplied(0, 0, 0, 36));
    p.circle_filled(Pos2::new(tx_thumb, cy), thumb_r, Color32::WHITE);

    if resp.clicked() {
        *checked = !*checked;
        return true;
    }
    false
}

fn blend_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let l = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_unmultiplied(l(a.r(), b.r()), l(a.g(), b.g()), l(a.b(), b.b()), l(a.a(), b.a()))
}

/// COUI Slider row — live updates during drag, returns `true` on release (commit).
pub fn slider_row(ui: &mut Ui, id: &str, label: &str, value: &mut u8, pal: &Palette) -> bool {
    slider_row_ex(ui, id, label, value, 100, &format!("{}%", value), pal).0
}

/// Extended slider supporting custom max (e.g. 0..10 for blue light) and custom display string.
/// Returns `(committed, is_dragging_now)`.
pub fn slider_row_ex(ui: &mut Ui, id: &str, label: &str, value: &mut u8, max_val: u8, display: &str, pal: &Palette) -> (bool, bool) {
    let max_f = max_val.max(1) as f32;
    let width = ui.available_width();
    let h = 68.0f32;
    let (rect, _) = ui.allocate_exact_size(vec2(width, h), Sense::hover());
    let p = ui.painter();

    p.text(Pos2::new(rect.left() + 12.0, rect.top() + 22.0), egui::Align2::LEFT_CENTER, label, egui::FontId::new(15.0, egui::FontFamily::Proportional), pal.text);
    p.text(Pos2::new(rect.right() - 12.0, rect.top() + 22.0), egui::Align2::RIGHT_CENTER, display, egui::FontId::new(15.0, egui::FontFamily::Proportional), pal.accent);

    let track_rect = Rect::from_min_max(Pos2::new(rect.left() + 12.0, rect.bottom() - 24.0), Pos2::new(rect.right() - 12.0, rect.bottom() - 12.0));
    let hit_rect = track_rect.expand2(vec2(0.0, 18.0));
    let resp = ui.interact(hit_rect, Id::new(id).with("slider"), Sense::click_and_drag());

    if resp.dragged() || resp.clicked() || resp.is_pointer_button_down_on() {
        if let Some(pos) = resp.interact_pointer_pos() {
            let f = ((pos.x - track_rect.left()) / track_rect.width()).clamp(0.0, 1.0);
            *value = (f * max_f).round() as u8;
        }
    }

    let frac = (*value as f32 / max_f).clamp(0.0, 1.0);
    let fill_rect = Rect::from_min_max(track_rect.min, Pos2::new(track_rect.left() + track_rect.width() * frac, track_rect.bottom()));
    p.rect_filled(track_rect, CornerRadius::same(255), if pal.dark { Color32::from_rgb(0x33, 0x33, 0x3A) } else { Color32::from_rgb(0xE2, 0xE3, 0xE6) });
    p.rect_filled(fill_rect, CornerRadius::same(255), pal.accent);

    let thumb_x = track_rect.left() + track_rect.width() * frac;
    let dragging = resp.is_pointer_button_down_on() || resp.dragged();
    let tr = if dragging { 12.0 } else { 10.5 };
    p.circle_filled(Pos2::new(thumb_x, track_rect.center().y + 1.5), tr + 1.0, Color32::from_rgba_unmultiplied(0, 0, 0, if pal.dark { 64 } else { 28 }));
    p.circle_filled(Pos2::new(thumb_x, track_rect.center().y), tr, Color32::WHITE);

    let committed = resp.drag_stopped() || resp.clicked();
    (committed, dragging)
}

/// COUI SegmentedControl: capsule track 40px high / 4px pad, sliding pill indicator, supports click & horizontal drag on indicator.
pub fn segmented(ui: &mut Ui, id: &str, labels: &[&str], selected: &mut usize, pal: &Palette) -> bool {
    let n = labels.len();
    if n == 0 {
        return false;
    }
    if *selected >= n {
        *selected = n - 1;
    }
    let width = ui.available_width();
    let height = 40.0f32;
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(255), pal.seg_track);

    let pad = 4.0;
    let inner_w = rect.width() - pad * 2.0;
    let seg_w = inner_w / n as f32;
    let seg_rect = |i: usize| -> Rect {
        let x0 = rect.left() + pad + i as f32 * seg_w;
        Rect::from_min_size(Pos2::new(x0, rect.top() + pad), vec2(seg_w, height - pad * 2.0))
    };

    // Animated indicator position (smooth cubic spring feel)
    let anim_x = ui.ctx().animate_value_with_time(Id::new(id).with("seg_x"), *selected as f32, 0.24);
    let indicator_base = seg_rect(0);
    let ind_x0 = rect.left() + pad + anim_x * seg_w;

    // Handle click or drag on track
    let hit_resp = ui.interact(rect, Id::new(id).with("seg_hit"), Sense::click_and_drag());
    let mut changed = false;
    if let Some(pos) = hit_resp.interact_pointer_pos() {
        if hit_resp.clicked() || hit_resp.dragged() {
            let idx = (((pos.x - rect.left() - pad) / seg_w).floor() as isize).clamp(0, n as isize - 1) as usize;
            if idx != *selected {
                *selected = idx;
                changed = true;
            }
        }
    }

    // Indicator drawn after track (above labels' background, labels drawn last so text sits on top)
    let ind_rect = Rect::from_min_size(Pos2::new(ind_x0, indicator_base.top()), vec2(seg_w, indicator_base.height()));
    p.rect_filled(ind_rect.translate(vec2(0.0, 1.5)), CornerRadius::same(255), Color32::from_rgba_unmultiplied(0, 0, 0, if pal.dark { 40 } else { 20 }));
    p.rect_filled(ind_rect, CornerRadius::same(255), pal.seg_ind);

    for (i, label) in labels.iter().enumerate() {
        let sr = seg_rect(i);
        let active = i == *selected;
        let col = if active { pal.text } else { pal.text2 };
        p.text(sr.center(), egui::Align2::CENTER_CENTER, label, egui::FontId::new(14.0, egui::FontFamily::Proportional), col);
    }
    changed
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BtnKind {
    Primary,
    Secondary,
    DangerSoft,
}

/// COUI capsule button with press rebound & hover fill.
pub fn button(ui: &mut Ui, text: &str, kind: BtnKind, width: f32, pal: &Palette) -> bool {
    let height = 40.0f32;
    let (rect, resp) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    let p = ui.painter();

    let press = ui.ctx().animate_bool_with_time_and_easing(resp.id.with("press"), resp.is_pointer_button_down_on(), 0.25, ease_spring);
    let r = Rect::from_center_size(rect.center(), vec2(rect.width() - 1.4 * press, rect.height() - 1.4 * press));

    match kind {
        BtnKind::Primary => {
            let mut fill = pal.accent;
            if resp.hovered() {
                fill = blend_color(pal.accent, Color32::WHITE, 0.10);
            }
            if resp.is_pointer_button_down_on() {
                fill = blend_color(pal.accent, Color32::BLACK, 0.12);
            }
            p.rect_filled(r, CornerRadius::same(255), fill);
            p.text(r.center(), egui::Align2::CENTER_CENTER, text, egui::FontId::new(14.0, egui::FontFamily::Proportional), Color32::WHITE);
        }
        BtnKind::Secondary => {
            let mut fill = pal.surface;
            if resp.hovered() {
                fill = blend_color(fill, pal.hover_fill, 0.6);
            }
            p.rect_filled(r, CornerRadius::same(255), fill);
            draw_contour(p, r, 255, pal.dark, true);
            p.text(r.center(), egui::Align2::CENTER_CENTER, text, egui::FontId::new(14.0, egui::FontFamily::Proportional), pal.text);
        }
        BtnKind::DangerSoft => {
            let mut fill = Color32::from_rgba_unmultiplied(235, 59, 47, 28);
            if resp.hovered() {
                fill = Color32::from_rgba_unmultiplied(235, 59, 47, 48);
            }
            p.rect_filled(r, CornerRadius::same(255), fill);
            p.text(r.center(), egui::Align2::CENTER_CENTER, text, egui::FontId::new(14.0, egui::FontFamily::Proportional), Color32::from_rgb(0xEB, 0x3B, 0x2F));
        }
    }

    resp.clicked()
}

/// Draw arc gauge ring segment for KPI cards.
pub fn arc_ring(painter: &egui::Painter, center: Pos2, radius: f32, fraction: f32, bg: Color32, fg: Color32, width: f32) {
    let segs = 48;
    let draw_arc = |from: f32, to: f32, col: Color32, w: f32| {
        let n = ((to - from) * segs as f32).max(1.0) as usize;
        for i in 0..n {
            let a0 = from + (to - from) * (i as f32 / n as f32);
            let a1 = from + (to - from) * ((i + 1) as f32 / n as f32);
            let s0 = -std::f32::consts::FRAC_PI_2 + a0 * std::f32::consts::TAU;
            let s1 = -std::f32::consts::FRAC_PI_2 + a1 * std::f32::consts::TAU;
            let p0 = Pos2::new(center.x + radius * s0.cos(), center.y + radius * s0.sin());
            let p1 = Pos2::new(center.x + radius * s1.cos(), center.y + radius * s1.sin());
            painter.line_segment([p0, p1], Stroke::new(w, col));
        }
    };
    draw_arc(0.0, 1.0, bg, width);
    if fraction > 0.01 {
        draw_arc(0.0, fraction.clamp(0.0, 1.0), fg, width);
    }
}

/// Capsule progress bar for meters.
pub fn progress_bar(painter: &egui::Painter, rect: Rect, fraction: f32, col: Color32, track: Color32) {
    painter.rect_filled(rect, CornerRadius::same(255), track);
    let w = rect.width() * fraction.clamp(0.0, 1.0);
    if w > 2.0 {
        painter.rect_filled(Rect::from_min_size(rect.min, vec2(w, rect.height())), CornerRadius::same(255), col);
    }
}
