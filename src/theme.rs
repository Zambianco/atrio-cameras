//! Cores, estilo, ícones e peças visuais usadas em todas as telas.

use eframe::egui::{
    self, pos2, vec2, Align2, Color32, CornerRadius, FontId, Pos2, Rect, Response, Sense, Shape, Stroke, StrokeKind,
    TextureHandle, TextureOptions, Ui, Vec2,
};

use std::sync::Arc;

use crate::stream::{Frame, Stream};

pub const BG: Color32 = Color32::from_rgb(13, 15, 18);
pub const PANEL: Color32 = Color32::from_rgb(24, 27, 32);
pub const CELL: Color32 = Color32::from_rgb(34, 38, 45);
pub const BUTTON: Color32 = Color32::from_rgb(46, 51, 60);
pub const HOVER: Color32 = Color32::from_rgb(62, 69, 81);
pub const ACCENT: Color32 = Color32::from_rgb(255, 193, 41);
pub const ON_ACCENT: Color32 = Color32::from_rgb(28, 22, 4);
pub const TEXT: Color32 = Color32::from_rgb(230, 233, 238);
pub const MUTED: Color32 = Color32::from_rgb(150, 157, 169);
pub const RECORDED: Color32 = Color32::from_rgb(58, 132, 230);
pub const DANGER: Color32 = Color32::from_rgb(240, 106, 100);

pub fn apply(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|s| {
        for (style, size) in [
            (egui::TextStyle::Body, 15.0),
            (egui::TextStyle::Button, 15.0),
            (egui::TextStyle::Small, 12.5),
            (egui::TextStyle::Heading, 21.0),
        ] {
            s.text_styles.insert(style, FontId::proportional(size));
        }
        s.spacing.item_spacing = vec2(8.0, 8.0);
        s.spacing.button_padding = vec2(12.0, 7.0);
        s.spacing.interact_size.y = 32.0;
        s.spacing.icon_width = 20.0;
        s.spacing.icon_width_inner = 12.0;
        let v = &mut s.visuals;
        v.panel_fill = PANEL;
        v.window_fill = PANEL;
        v.extreme_bg_color = BG;
        v.override_text_color = Some(TEXT);
        v.selection.bg_fill = ACCENT;
        v.selection.stroke = Stroke::new(1.0_f32, ON_ACCENT);
        for (w, fill) in [
            (&mut v.widgets.inactive, BUTTON),
            (&mut v.widgets.hovered, HOVER),
            (&mut v.widgets.active, HOVER),
            (&mut v.widgets.open, HOVER),
        ] {
            w.corner_radius = CornerRadius::same(6);
            w.bg_fill = fill;
            w.weak_bg_fill = fill;
            w.bg_stroke = Stroke::NONE;
            w.expansion = 0.0;
        }
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BUTTON);
    });
}

pub fn bar() -> egui::Frame {
    egui::Frame::new().fill(PANEL).inner_margin(egui::Margin::symmetric(12, 8))
}

// ───────────── ícones (desenhados, para não depender de fonte) ─────────────

#[derive(Clone, Copy, PartialEq)]
pub enum Icon {
    Camera,
    History,
    Sliders,
    Grid,
    Expand,
    Play,
    Pause,
    Left,
    Right,
    Plus,
    Close,
    Bigger,
    Copy,
    Lock,
    Undo,
    Photo,
}

pub fn icon(p: &egui::Painter, c: Pos2, size: f32, kind: Icon, color: Color32) {
    let u = size / 20.0;
    let at = |x: f32, y: f32| pos2(c.x + x * u, c.y + y * u);
    let st = Stroke::new(1.8 * u, color);
    let line = |pts: &[(f32, f32)]| {
        p.add(Shape::line(pts.iter().map(|&(x, y)| at(x, y)).collect(), st));
    };
    let fill = |pts: &[(f32, f32)]| {
        p.add(Shape::convex_polygon(pts.iter().map(|&(x, y)| at(x, y)).collect(), color, Stroke::NONE));
    };
    match kind {
        Icon::Camera => {
            p.rect_stroke(Rect::from_two_pos(at(-9.0, -6.0), at(3.5, 6.0)), 2.0 * u, st, StrokeKind::Middle);
            fill(&[(4.5, -1.5), (9.5, -5.0), (9.5, 5.0), (4.5, 1.5)]);
        }
        Icon::History => {
            p.circle_stroke(c, 8.5 * u, st);
            line(&[(0.0, -5.0), (0.0, 0.5), (4.0, 2.5)]);
        }
        Icon::Sliders => {
            for (y, k) in [(-6.0, 3.0), (0.0, -4.0), (6.0, 1.0)] {
                line(&[(-9.0, y), (9.0, y)]);
                p.circle_filled(at(k, y), 2.8 * u, color);
            }
        }
        Icon::Grid => {
            for (x, y) in [(-8.0, -8.0), (1.0, -8.0), (-8.0, 1.0), (1.0, 1.0)] {
                p.rect_stroke(Rect::from_two_pos(at(x, y), at(x + 7.0, y + 7.0)), 1.0 * u, st, StrokeKind::Middle);
            }
        }
        Icon::Expand => {
            for (sx, sy) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                line(&[(8.0 * sx, 3.0 * sy), (8.0 * sx, 8.0 * sy), (3.0 * sx, 8.0 * sy)]);
            }
        }
        Icon::Play => fill(&[(-5.0, -8.0), (8.0, 0.0), (-5.0, 8.0)]),
        Icon::Pause => {
            fill(&[(-6.0, -7.5), (-2.0, -7.5), (-2.0, 7.5), (-6.0, 7.5)]);
            fill(&[(2.0, -7.5), (6.0, -7.5), (6.0, 7.5), (2.0, 7.5)]);
        }
        Icon::Left => line(&[(3.5, -7.0), (-3.5, 0.0), (3.5, 7.0)]),
        Icon::Right => line(&[(-3.5, -7.0), (3.5, 0.0), (-3.5, 7.0)]),
        Icon::Plus => {
            line(&[(-7.0, 0.0), (7.0, 0.0)]);
            line(&[(0.0, -7.0), (0.0, 7.0)]);
        }
        Icon::Close => {
            line(&[(-6.0, -6.0), (6.0, 6.0)]);
            line(&[(6.0, -6.0), (-6.0, 6.0)]);
        }
        Icon::Copy => {
            p.rect_stroke(Rect::from_two_pos(at(-3.0, -3.0), at(8.0, 8.0)), 1.5 * u, st, StrokeKind::Middle);
            line(&[(-6.0, 4.0), (-8.0, 4.0), (-8.0, -8.0), (4.0, -8.0), (4.0, -6.0)]);
        }
        Icon::Undo => {
            line(&[(-3.5, -8.0), (-8.0, -3.5), (-3.5, 1.0)]);
            line(&[(-8.0, -3.5), (3.0, -3.5), (6.5, -2.0), (8.0, 2.0), (6.5, 6.0), (3.0, 7.5), (-3.0, 7.5)]);
        }
        Icon::Photo => {
            p.rect_stroke(Rect::from_two_pos(at(-9.0, -5.0), at(9.0, 7.5)), 2.0 * u, st, StrokeKind::Middle);
            p.circle_stroke(at(0.0, 1.2), 3.4 * u, st);
            line(&[(-4.0, -5.0), (-2.5, -8.0), (2.5, -8.0), (4.0, -5.0)]);
        }
        Icon::Lock => {
            p.rect_filled(Rect::from_two_pos(at(-7.0, -1.0), at(7.0, 9.0)), 1.5 * u, color);
            line(&[(-4.5, -1.0), (-4.5, -5.0), (-2.5, -8.0), (2.5, -8.0), (4.5, -5.0), (4.5, -1.0)]);
        }
        Icon::Bigger => {
            line(&[(-7.0, 7.0), (7.0, -7.0)]);
            line(&[(1.0, -7.0), (7.0, -7.0), (7.0, -1.0)]);
            line(&[(-1.0, 7.0), (-7.0, 7.0), (-7.0, 1.0)]);
        }
    }
}

/// Botão só com ícone; a dica explica o que faz.
pub fn icon_button(ui: &mut Ui, kind: Icon, size: Vec2, tip: &str) -> Response {
    let (rect, r) = ui.allocate_exact_size(size, Sense::click());
    paint_icon_button(ui, rect, &r, kind);
    r.on_hover_text(tip)
}

/// Igual, em uma posição fixa (por cima do vídeo).
pub fn icon_button_at(ui: &Ui, rect: Rect, id: impl std::hash::Hash, kind: Icon, tip: &str) -> Response {
    let r = ui.interact(rect, ui.id().with(id), Sense::click());
    ui.painter().rect_filled(rect, 6.0, Color32::from_black_alpha(170));
    if r.hovered() {
        ui.painter().rect_filled(rect, 6.0, HOVER);
    }
    icon(ui.painter(), rect.center(), rect.height().min(rect.width()) * 0.5, kind, TEXT);
    r.on_hover_text(tip).on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn paint_icon_button(ui: &Ui, rect: Rect, r: &Response, kind: Icon) {
    let on = ui.is_enabled();
    ui.painter().rect_filled(rect, 6.0, if r.hovered() && on { HOVER } else { BUTTON });
    icon(ui.painter(), rect.center(), rect.height() * 0.5, kind, if on { TEXT } else { MUTED });
}

/// Botão com ícone e texto.
pub fn button(ui: &mut Ui, kind: Icon, text: &str) -> Response {
    let g = ui.painter().layout_no_wrap(text.into(), FontId::proportional(15.0), TEXT);
    let (rect, r) = ui.allocate_exact_size(vec2(g.size().x + 46.0, 32.0), Sense::click());
    ui.painter().rect_filled(rect, 6.0, if r.hovered() { HOVER } else { BUTTON });
    icon(ui.painter(), pos2(rect.left() + 20.0, rect.center().y), 16.0, kind, TEXT);
    ui.painter().galley(pos2(rect.left() + 34.0, rect.center().y - g.size().y / 2.0), g, TEXT);
    r
}

/// Exemplo dentro de um campo vazio, apagado para não parecer já digitado.
pub fn hint(text: &str) -> egui::RichText {
    egui::RichText::new(text).color(Color32::from_gray(95))
}

/// Ação principal da tela.
pub fn primary(ui: &mut Ui, text: &str) -> Response {
    ui.add(egui::Button::new(egui::RichText::new(text).color(ON_ACCENT).strong()).fill(ACCENT))
}

/// Aba / opção marcada.
pub fn choice(ui: &mut Ui, text: &str, on: bool) -> Response {
    let t = egui::RichText::new(text).color(if on { ON_ACCENT } else { TEXT });
    ui.add(egui::Button::new(t).fill(if on { ACCENT } else { BUTTON }))
}

/// Aba de visão; a travada por PIN mostra um cadeado.
pub fn tab(ui: &mut Ui, text: &str, on: bool, locked: bool) -> Response {
    if !locked {
        return choice(ui, text, on);
    }
    let color = if on { ON_ACCENT } else { TEXT };
    let g = ui.painter().layout_no_wrap(text.into(), egui::TextStyle::Button.resolve(ui.style()), color);
    let (rect, r) = ui.allocate_exact_size(vec2(g.size().x + 24.0 + LOCK_WIDTH, 32.0), Sense::click());
    let fill = if on { ACCENT } else if r.hovered() { HOVER } else { BUTTON };
    ui.painter().rect_filled(rect, 6.0, fill);
    icon(ui.painter(), pos2(rect.left() + 18.0, rect.center().y), 13.0, Icon::Lock, color);
    ui.painter().galley(pos2(rect.left() + 12.0 + LOCK_WIDTH, rect.center().y - g.size().y / 2.0), g, color);
    r
}

/// Quanto o cadeado alarga a aba.
pub const LOCK_WIDTH: f32 = 18.0;

/// "- N +": devolve o novo valor se mudou.
pub fn stepper(ui: &mut Ui, label: &str, value: usize, range: std::ops::RangeInclusive<usize>) -> Option<usize> {
    let mut v = value;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.colored_label(MUTED, label);
        if ui.add(egui::Button::new("-").min_size(vec2(32.0, 32.0))).clicked() && v > *range.start() {
            v -= 1;
        }
        ui.add(egui::DragValue::new(&mut v).range(range.clone()).speed(0.05));
        if ui.add(egui::Button::new("+").min_size(vec2(32.0, 32.0))).clicked() && v < *range.end() {
            v += 1;
        }
    });
    (v != value).then_some(v)
}

/// Etiqueta de texto sobre o vídeo.
pub fn tag(p: &egui::Painter, anchor: Align2, at: Pos2, text: &str, size: f32) -> Rect {
    let g = p.layout_no_wrap(text.into(), FontId::proportional(size), TEXT);
    let r = anchor.anchor_size(at, g.size() + vec2(14.0, 8.0));
    p.rect_filled(r, 5.0, Color32::from_black_alpha(180));
    p.galley(r.min + vec2(7.0, 4.0), g, TEXT);
    r
}

/// Número da posição na tela. `at` é o canto de baixo, à esquerda; tem a altura da etiqueta do nome.
pub fn badge(p: &egui::Painter, at: Pos2, number: usize, fill: Color32, color: Color32) -> Rect {
    let g = p.layout_no_wrap(number.to_string(), FontId::proportional(17.0), color);
    let h = p.layout_no_wrap("0".into(), FontId::proportional(13.0), color).size().y + 8.0;
    let r = Align2::LEFT_BOTTOM.anchor_size(at, vec2((g.size().x + 12.0).max(h), h));
    p.rect_filled(r, 5.0, fill);
    p.galley(r.center() - g.size() / 2.0, g, color);
    r
}

// ───────────── vídeo ─────────────

pub const FULL: Rect = Rect { min: Pos2::ZERO, max: pos2(1.0, 1.0) };

/// Devolve o quadro, se chegou um novo (a foto é tirada dele).
pub fn update_tex(ctx: &egui::Context, tex: &mut Option<TextureHandle>, stream: &Stream) -> Option<Arc<Frame>> {
    let f = stream.take_frame()?;
    let img = egui::ColorImage::from_rgba_premultiplied([f.w, f.h], &f.data);
    match tex {
        Some(t) => t.set(img, TextureOptions::LINEAR),
        None => *tex = Some(ctx.load_texture("video", img, TextureOptions::LINEAR)),
    }
    Some(f)
}

/// Maior retângulo 16:9 dentro de `rect`.
pub fn fit(rect: Rect) -> Rect {
    let a = 16.0 / 9.0;
    let size = if rect.width() / rect.height() > a {
        vec2(rect.height() * a, rect.height())
    } else {
        vec2(rect.width(), rect.width() / a)
    };
    Rect::from_center_size(rect.center(), size)
}

/// Desenha o vídeo. Se não estiver chegando imagem, escurece a última e diz por quê.
pub fn video(p: &egui::Painter, rect: Rect, tex: Option<&TextureHandle>, uv: Rect, notice: Option<&str>) {
    p.rect_filled(rect, 0.0, CELL);
    let img = fit(rect);
    if let Some(t) = tex {
        p.image(t.id(), img, uv, Color32::WHITE);
    }
    if let Some(text) = notice {
        p.rect_filled(if tex.is_some() { img } else { rect }, 0.0, Color32::from_black_alpha(130));
        let g = p.layout(text.into(), FontId::proportional(15.0), TEXT, rect.width() - 16.0);
        p.galley(rect.center() - g.size() / 2.0, g, TEXT);
    }
}

/// Zoom digital: a rodinha aproxima no ponto do cursor e arrastar move a imagem.
pub struct PanZoom {
    pub scale: f32,
    min: Pos2,
}

impl Default for PanZoom {
    fn default() -> Self {
        PanZoom { scale: 1.0, min: Pos2::ZERO }
    }
}

impl PanZoom {
    pub fn uv(&self) -> Rect {
        Rect::from_min_size(self.min, Vec2::splat(1.0 / self.scale))
    }

    /// `at` é a posição do cursor dentro da imagem, de 0 a 1.
    pub fn zoom_at(&mut self, at: Pos2, factor: f32) {
        let point = self.min + at.to_vec2() / self.scale;
        self.scale = (self.scale * factor).clamp(1.0, 12.0);
        self.min = point - at.to_vec2() / self.scale;
        self.clamp();
    }

    pub fn pan(&mut self, delta: Vec2) {
        self.min -= delta / self.scale;
        self.clamp();
    }

    fn clamp(&mut self) {
        let max = 1.0 - 1.0 / self.scale;
        self.min = pos2(self.min.x.clamp(0.0, max), self.min.y.clamp(0.0, max));
    }

    /// Trata mouse e desenha o indicador com miniatura. `r` precisa aceitar clique e arraste.
    pub fn handle(&mut self, ui: &Ui, rect: Rect, r: &Response) {
        let img = fit(rect);
        let scroll = ui.input(|i| i.smooth_scroll_delta.y);
        if let (Some(pos), true) = (r.hover_pos(), scroll != 0.0) {
            let at = ((pos - img.min) / img.size()).clamp(Vec2::ZERO, Vec2::splat(1.0));
            self.zoom_at(at.to_pos2(), (scroll * 0.005).exp());
        }
        if self.scale > 1.0 {
            if r.dragged() {
                self.pan(r.drag_delta() / img.size());
            }
            ui.ctx().set_cursor_icon(if r.dragged() {
                egui::CursorIcon::Grabbing
            } else if r.hovered() {
                egui::CursorIcon::Grab
            } else {
                egui::CursorIcon::Default
            });
        }
    }

    pub fn minimap(&self, p: &egui::Painter, rect: Rect, tex: Option<&TextureHandle>) {
        let Some(t) = tex.filter(|_| self.scale > 1.01) else { return };
        let m = Rect::from_min_size(rect.right_bottom() - vec2(204.0, 120.0), vec2(192.0, 108.0));
        p.image(t.id(), m, FULL, Color32::WHITE);
        p.rect_stroke(m, 0.0, Stroke::new(1.0_f32, MUTED), StrokeKind::Outside);
        let uv = self.uv();
        let v = Rect::from_min_max(m.min + uv.min.to_vec2() * m.size(), m.min + uv.max.to_vec2() * m.size());
        p.rect_stroke(v, 0.0, Stroke::new(2.0_f32, ACCENT), StrokeKind::Inside);
        let text = format!("{:.1}x", self.scale).replace('.', ",");
        tag(p, Align2::RIGHT_BOTTOM, m.right_top() - vec2(0.0, 6.0), &format!("Zoom {text} (duplo clique volta ao normal)"), 13.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_mantem_o_ponto_do_cursor() {
        let mut z = PanZoom::default();
        let at = pos2(0.7, 0.3);
        z.zoom_at(at, 2.0);
        z.zoom_at(at, 1.5);
        let under = z.uv().min + at.to_vec2() / z.scale;
        assert!((under - at).length() < 1e-4, "{under:?}");
        z.zoom_at(pos2(0.1, 0.9), 0.01);
        assert_eq!((z.scale, z.uv()), (1.0, FULL));
    }
}
