//! Tela de gravações: escolhe a câmera e o dia à esquerda e clica no horário na linha do tempo.

use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{Datelike, Local, NaiveDate, Timelike};
use eframe::egui::{self, pos2, vec2, Align2, Color32, FontId, Key, Rect, Sense, Stroke, TextureHandle};

use crate::config::Camera;
use crate::isapi;
use crate::jobs::{self, Clip, Jobs};
use crate::stream::{Frame, Stream};
use crate::theme::{self, Icon, PanZoom};

const DAY: f32 = 86_400.0;
/// Maior trecho que dá para salvar de uma vez.
const MAX_CLIP: f32 = 2.0 * 3600.0;
const MONTHS: [&str; 12] = [
    "Janeiro",
    "Fevereiro",
    "Março",
    "Abril",
    "Maio",
    "Junho",
    "Julho",
    "Agosto",
    "Setembro",
    "Outubro",
    "Novembro",
    "Dezembro",
];
const WEEK: [&str; 7] = ["domingo", "segunda", "terça", "quarta", "quinta", "sexta", "sábado"];

type Segments = Vec<(f32, f32)>;

enum Loaded {
    Segments(String, NaiveDate, Result<Segments, String>),
    Days(String, i32, u32, Vec<u32>),
}

#[derive(PartialEq)]
enum Search {
    Loading,
    Ready,
    Failed(String),
}

pub enum Action {
    None,
    /// Abrir esta câmera ao vivo.
    Live(usize),
}

pub struct Playback {
    pub cam: usize,
    date: NaiveDate,
    month: (i32, u32),
    /// Segundos desde a meia-noite.
    pos: f32,
    started: f32,
    stream: Option<Stream>,
    paused: bool,
    speed: u32,
    tex: Option<TextureHandle>,
    /// Imagem que está na tela, para a foto.
    shot: Option<Arc<Frame>>,
    /// Trecho marcado para salvar: início e fim.
    mark: (Option<f32>, Option<f32>),
    zoom: PanZoom,
    segments: Segments,
    search: Search,
    searched_at: Instant,
    play_when_ready: bool,
    days: HashMap<(String, i32, u32), Vec<u32>>,
    tx: Sender<Loaded>,
    rx: Receiver<Loaded>,
    /// Trecho visível da linha do tempo.
    left: f32,
    span: f32,
    scrub: Option<f32>,
    goto: String,
    msg: String,
}

fn now() -> (NaiveDate, f32) {
    let n = Local::now().naive_local();
    (n.date(), n.num_seconds_from_midnight() as f32)
}

fn hms(s: f32) -> String {
    let s = s.clamp(0.0, DAY - 1.0) as u32;
    format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// Aceita "14:35", "14:35:20", "14h35", "1435" e "9".
fn parse_time(text: &str) -> Option<f32> {
    let t = text.trim().to_lowercase().replace(['h', '.', ' '], ":");
    let t = t.trim_end_matches(':');
    let parts: Vec<u32> = if t.len() == 4 && t.bytes().all(|b| b.is_ascii_digit()) {
        vec![t[..2].parse().ok()?, t[2..].parse().ok()?]
    } else {
        t.split(':').map(|p| p.parse().ok()).collect::<Option<_>>()?
    };
    let (h, m, s) = (*parts.first()?, *parts.get(1).unwrap_or(&0), *parts.get(2).unwrap_or(&0));
    (parts.len() <= 3 && h < 24 && m < 60 && s < 60).then_some((h * 3600 + m * 60 + s) as f32)
}

/// Horário com gravação mais próximo, daqui para a frente (ou o fim do último trecho).
fn snap(segments: &[(f32, f32)], pos: f32) -> Option<f32> {
    segments
        .iter()
        .find(|s| pos < s.1 - 1.0)
        .map(|s| pos.max(s.0))
        .or_else(|| segments.last().map(|s| (s.1 - 10.0).max(s.0)))
}

fn weekday(d: NaiveDate) -> &'static str {
    WEEK[d.weekday().num_days_from_sunday() as usize]
}

impl Playback {
    pub fn new() -> Self {
        let (date, _) = now();
        let (tx, rx) = channel();
        Playback {
            cam: 0,
            date,
            month: (date.year(), date.month()),
            pos: 0.0,
            started: 0.0,
            stream: None,
            paused: false,
            speed: 1,
            tex: None,
            shot: None,
            mark: (None, None),
            zoom: PanZoom::default(),
            segments: vec![],
            search: Search::Loading,
            searched_at: Instant::now(),
            play_when_ready: false,
            days: HashMap::new(),
            tx,
            rx,
            left: 0.0,
            span: DAY,
            scrub: None,
            goto: String::new(),
            msg: String::new(),
        }
    }

    /// Abre a tela nesta câmera, alguns minutos atrás: é quase sempre o que se quer rever.
    pub fn open_recent(&mut self, ctx: &egui::Context, cams: &[Camera], cam: usize) {
        let (date, secs) = now();
        self.speed = 1;
        self.span = 3600.0;
        self.load(ctx, cams, cam, date, (secs - 300.0).max(0.0));
        self.center();
    }

    pub fn close(&mut self) {
        self.stream = None;
        (self.tex, self.shot) = (None, None);
        self.play_when_ready = false;
    }

    /// Troca câmera e/ou dia: busca os trechos gravados e toca assim que souber onde há gravação.
    fn load(&mut self, ctx: &egui::Context, cams: &[Camera], cam: usize, date: NaiveDate, pos: f32) {
        self.stream = None;
        (self.tex, self.shot) = (None, None);
        self.zoom = PanZoom::default();
        // O trecho marcado continua ao trocar de câmera, para salvar a mesma ocorrência de outro ângulo.
        if date != self.date {
            self.mark = (None, None);
        }
        self.cam = cam;
        self.date = date;
        self.month = (date.year(), date.month());
        self.pos = pos;
        self.paused = false;
        self.msg.clear();
        self.segments.clear();
        self.search = Search::Loading;
        self.play_when_ready = true;
        self.fetch_segments(ctx, cams);
        self.fetch_days(ctx, cams);
    }

    fn fetch_segments(&mut self, ctx: &egui::Context, cams: &[Camera]) {
        let Some(c) = cams.get(self.cam) else { return };
        self.searched_at = Instant::now();
        let (key, target, date, tx, ctx) = (c.key.clone(), c.target.clone(), self.date, self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let res = isapi::recordings(&target, date).map_err(|e| e.message());
            let _ = tx.send(Loaded::Segments(key, date, res));
            ctx.request_repaint();
        });
    }

    fn fetch_days(&mut self, ctx: &egui::Context, cams: &[Camera]) {
        let Some(c) = cams.get(self.cam) else { return };
        let (y, m) = self.month;
        if self.days.contains_key(&(c.key.clone(), y, m)) {
            return;
        }
        let (key, target, tx, ctx) = (c.key.clone(), c.target.clone(), self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            if let Ok(days) = isapi::recorded_days(&target, y, m) {
                let _ = tx.send(Loaded::Days(key, y, m, days));
                ctx.request_repaint();
            }
        });
    }

    fn is_today(&self) -> bool {
        self.date == now().0
    }

    /// Toca a partir deste horário do dia escolhido.
    fn seek(&mut self, ctx: &egui::Context, cams: &[Camera], pos: f32) {
        let Some(cam) = cams.get(self.cam) else { return };
        if self.search == Search::Loading {
            self.pos = pos;
            self.play_when_ready = true;
            return;
        }
        self.msg.clear();
        self.paused = false;
        let mut pos = pos.clamp(0.0, DAY - 1.0);
        if self.search == Search::Ready {
            match snap(&self.segments, pos) {
                Some(p) => {
                    if (p - pos).abs() > 15.0 {
                        self.msg = format!("Sem gravação às {}. Mostrando a partir de {}.", hms(pos), hms(p));
                    }
                    pos = p;
                }
                None => {
                    self.stream = None;
                    (self.tex, self.shot) = (None, None);
                    self.msg = "Esta câmera não tem gravação neste dia.".into();
                    return;
                }
            }
        }
        self.pos = pos;
        self.started = pos;
        let midnight = self.date.and_hms_opt(0, 0, 0).unwrap();
        let a = (midnight + chrono::Duration::seconds(pos as i64)).format("%Y%m%dT%H%M%SZ");
        let b = (midnight + chrono::Duration::seconds(DAY as i64 - 1)).format("%Y%m%dT%H%M%SZ");
        let url = format!("{}?starttime={a}&endtime={b}", cam.playback_base);
        let mut s = Stream::new_playback(url, format!("{a}-{b}"), self.speed, ctx.clone());
        s.start();
        self.stream = Some(s);
        self.follow();
    }

    fn toggle_pause(&mut self, ctx: &egui::Context, cams: &[Camera]) {
        if self.stream.is_some() && !self.paused {
            // Solta a conexão com o NVR e guarda o ponto: retomar leva menos de um segundo.
            self.paused = true;
            self.stream = None;
        } else {
            self.seek(ctx, cams, self.pos);
        }
    }

    fn set_speed(&mut self, ctx: &egui::Context, cams: &[Camera], speed: u32) {
        self.speed = speed;
        if self.stream.is_some() {
            self.seek(ctx, cams, self.pos);
        }
    }

    fn center(&mut self) {
        self.left = self.pos - self.span / 2.0;
        self.clamp_window();
    }

    fn follow(&mut self) {
        if self.pos < self.left || self.pos > self.left + self.span * 0.96 {
            self.left = self.pos - self.span * 0.2;
            self.clamp_window();
        }
    }

    fn clamp_window(&mut self) {
        self.span = self.span.clamp(600.0, DAY);
        self.left = self.left.clamp(0.0, DAY - self.span);
    }

    pub fn tick(&mut self, ctx: &egui::Context, cams: &[Camera]) {
        while let Ok(l) = self.rx.try_recv() {
            let current = cams.get(self.cam).map(|c| c.key.as_str()).unwrap_or("");
            match l {
                Loaded::Segments(key, date, res) if key == current && date == self.date => {
                    match res {
                        Ok(s) => {
                            self.segments = s;
                            self.search = Search::Ready;
                        }
                        // Numa atualização que falhou, mantém o que já sabia.
                        Err(_) if self.search == Search::Ready => {}
                        Err(e) => self.search = Search::Failed(e),
                    }
                    if std::mem::take(&mut self.play_when_ready) {
                        self.seek(ctx, cams, self.pos);
                    }
                }
                Loaded::Days(key, y, m, days) => {
                    self.days.insert((key, y, m), days);
                }
                _ => {}
            }
        }
        if self.is_today() && self.searched_at.elapsed() > Duration::from_secs(60) {
            self.fetch_segments(ctx, cams);
        }
        let Some(s) = &mut self.stream else { return };
        s.tick();
        if let Some(f) = theme::update_tex(ctx, &mut self.tex, s) {
            self.shot = Some(f);
        }
        if let Some(e) = s.elapsed() {
            self.pos = (self.started + e).min(DAY - 1.0);
        }
        let error = s.error();
        if self.scrub.is_none() {
            self.follow();
        }
        if let Some(err) = error {
            self.stream = None;
            let (today, secs) = now();
            let next = self.segments.iter().find(|g| g.0 > self.pos + 1.0).map(|g| g.0);
            if let Some(n) = next {
                self.seek(ctx, cams, n);
                self.msg = format!("Pulou o intervalo sem gravação. Continuando de {}.", hms(n));
            } else if self.date == today && secs - self.pos < 90.0 {
                self.msg = "Você chegou ao momento atual.".into();
            } else if err.starts_with("Fim") {
                self.msg = "Fim das gravações deste dia.".into();
            } else {
                self.msg = format!("A reprodução parou: {err}");
            }
        }
    }

    // ───────────── interface ─────────────

    pub fn ui(&mut self, ctx: &egui::Context, cams: &[Camera], jobs: &mut Jobs) -> Action {
        let mut action = Action::None;
        if cams.is_empty() {
            return action;
        }
        if !ctx.wants_keyboard_input() {
            let (space, l, r) = ctx
                .input(|i| (i.key_pressed(Key::Space), i.key_pressed(Key::ArrowLeft), i.key_pressed(Key::ArrowRight)));
            if space {
                self.toggle_pause(ctx, cams);
            }
            if l || r {
                self.seek(ctx, cams, self.pos + if r { 10.0 } else { -10.0 });
            }
        }

        egui::SidePanel::left("rec_side").exact_width(258.0).resizable(false).frame(theme::bar()).show(ctx, |ui| {
            ui.add_space(4.0);
            self.calendar(ui, cams);
            ui.separator();
            ui.colored_label(theme::MUTED, "Câmera");
            let mut pick = None;
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 3.0;
                for (i, c) in cams.iter().enumerate() {
                    let on = i == self.cam;
                    let text = egui::RichText::new(&c.name).color(if on { theme::ON_ACCENT } else { theme::TEXT });
                    let b = egui::Button::new(text).fill(if on { theme::ACCENT } else { theme::PANEL });
                    let r = ui.with_layout(egui::Layout::top_down_justified(egui::Align::Min), |ui| ui.add(b)).inner;
                    if r.clicked() && !on {
                        pick = Some(i);
                    }
                }
            });
            if let Some(i) = pick {
                // Mesmo dia e horário na outra câmera: serve para seguir alguém de uma para a outra.
                self.load(ctx, cams, i, self.date, self.pos);
            }
        });

        egui::TopBottomPanel::top("rec_top").frame(theme::bar()).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(&cams[self.cam].name).size(18.0).strong());
                let day = if self.is_today() { "hoje".to_string() } else { weekday(self.date).to_string() };
                ui.colored_label(theme::MUTED, format!("{day}, {}", self.date.format("%d/%m/%Y")));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if theme::button(ui, Icon::Camera, "Ver ao vivo").clicked() {
                        action = Action::Live(self.cam);
                    }
                    if let Some(f) = &self.shot {
                        if theme::button(ui, Icon::Photo, "Foto").on_hover_text("Salvar esta imagem no PC").clicked() {
                            jobs.photo(ctx, f.clone(), &cams[self.cam].name, jobs::at(self.date, self.pos));
                        }
                    }
                });
            });
        });

        egui::TopBottomPanel::bottom("rec_bottom").frame(theme::bar()).show(ctx, |ui| {
            self.controls(ui, ctx, cams);
            self.clip_bar(ui, ctx, &cams[self.cam], jobs);
            self.timeline(ui, ctx, cams);
        });

        egui::CentralPanel::default().frame(egui::Frame::new().fill(theme::BG)).show(ctx, |ui| {
            let rect = ui.available_rect_before_wrap();
            let r = ui.interact(rect, ui.id().with("rec_video"), Sense::click_and_drag());
            self.zoom.handle(ui, rect, &r);
            if r.double_clicked() {
                self.zoom = PanZoom::default();
            }
            let p = ui.painter_at(rect);
            theme::video(&p, rect, self.tex.as_ref(), self.zoom.uv(), None);
            self.zoom.minimap(&p, rect, self.tex.as_ref());

            let waiting = self.search == Search::Loading || (self.stream.is_some() && self.tex.is_none());
            if waiting {
                p.text(
                    rect.center(),
                    Align2::CENTER_CENTER,
                    "Abrindo gravação...",
                    FontId::proportional(17.0),
                    theme::TEXT,
                );
            } else if !self.msg.is_empty() {
                let at = if self.tex.is_some() {
                    pos2(rect.center().x, rect.top() + 16.0)
                } else {
                    rect.center() - vec2(0.0, 16.0)
                };
                theme::tag(&p, Align2::CENTER_TOP, at, &self.msg, 16.0);
            } else if self.paused {
                theme::tag(&p, Align2::CENTER_TOP, pos2(rect.center().x, rect.top() + 16.0), "Pausado", 16.0);
            }
        });
        action
    }

    fn calendar(&mut self, ui: &mut egui::Ui, cams: &[Camera]) {
        let ctx = ui.ctx().clone();
        let (y, m) = self.month;
        let today = now().0;
        let mut go = 0i32;
        ui.horizontal(|ui| {
            if theme::icon_button(ui, Icon::Left, vec2(32.0, 30.0), "Mês anterior").clicked() {
                go = -1;
            }
            let w = ui.available_width() - 40.0;
            ui.add_sized(
                [w, 30.0],
                egui::Label::new(egui::RichText::new(format!("{} {y}", MONTHS[m as usize - 1])).strong()),
            );
            let next = ui.add_enabled_ui((y, m) < (today.year(), today.month()), |ui| {
                theme::icon_button(ui, Icon::Right, vec2(32.0, 30.0), "Próximo mês").clicked()
            });
            if next.inner {
                go = 1;
            }
        });
        if go != 0 {
            let n = y * 12 + m as i32 - 1 + go;
            self.month = (n.div_euclid(12), n.rem_euclid(12) as u32 + 1);
            self.fetch_days(&ctx, cams);
        }

        let (y, m) = self.month;
        let recorded = self.days.get(&(cams[self.cam].key.clone(), y, m));
        let first = NaiveDate::from_ymd_opt(y, m, 1).unwrap();
        let start = first.weekday().num_days_from_sunday() as usize;
        let count = (28..=31).rev().find(|&d| NaiveDate::from_ymd_opt(y, m, d).is_some()).unwrap();
        let cell = vec2(ui.available_width() / 7.0, 30.0);
        let (area, _) = ui.allocate_exact_size(vec2(cell.x * 7.0, 20.0 + cell.y * 6.0), Sense::hover());
        for (i, d) in ["D", "S", "T", "Q", "Q", "S", "S"].iter().enumerate() {
            let c = area.min + vec2((i as f32 + 0.5) * cell.x, 9.0);
            ui.painter().text(c, Align2::CENTER_CENTER, d, FontId::proportional(12.0), theme::MUTED);
        }
        let mut pick = None;
        for d in 1..=count {
            let n = start + d as usize - 1;
            let min = area.min + vec2((n % 7) as f32 * cell.x, 20.0 + (n / 7) as f32 * cell.y);
            let rect = Rect::from_min_size(min, cell).shrink(1.5);
            let date = NaiveDate::from_ymd_opt(y, m, d).unwrap();
            let has = recorded.map_or(date <= today, |r| r.contains(&d));
            let selected = date == self.date;
            let r = ui.interact(rect, ui.id().with(("day", d)), if has { Sense::click() } else { Sense::hover() });
            let (fill, color) = if selected {
                (theme::ACCENT, theme::ON_ACCENT)
            } else if has {
                (if r.hovered() { theme::HOVER } else { theme::CELL }, theme::TEXT)
            } else {
                (Color32::TRANSPARENT, Color32::from_gray(85))
            };
            ui.painter().rect_filled(rect, 5.0, fill);
            if date == today && !selected {
                ui.painter().rect_stroke(rect, 5.0, Stroke::new(1.0_f32, theme::ACCENT), egui::StrokeKind::Inside);
            }
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, d, FontId::proportional(14.0), color);
            let tip = if has { weekday(date) } else { "Sem gravação" };
            if r.on_hover_text(tip).clicked() {
                pick = Some(date);
            }
        }
        if let Some(date) = pick {
            let (today, secs) = now();
            let pos = if date == today { self.pos.min(secs - 60.0).max(0.0) } else { self.pos };
            self.load(&ctx, cams, self.cam, date, pos);
        }
    }

    fn controls(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, cams: &[Camera]) {
        // Cada grupo tem largura fixa: em janela estreita, o que não cabe desce para a linha de baixo.
        let layout = egui::Layout::left_to_right(egui::Align::Center);
        let group = |w: f32| (vec2(w, 36.0), layout);
        ui.horizontal_wrapped(|ui| {
            let (size, l) = group(340.0);
            ui.allocate_ui_with_layout(size, l, |ui| {
                let mut jump = None;
                for (label, d) in [("-1 min", -60.0), ("-10 s", -10.0)] {
                    if ui.button(label).clicked() {
                        jump = Some(d);
                    }
                }
                let playing = self.stream.is_some();
                let (rect, r) = ui.allocate_exact_size(vec2(52.0, 36.0), Sense::click());
                ui.painter().rect_filled(rect, 8.0, theme::ACCENT);
                theme::icon(
                    ui.painter(),
                    rect.center(),
                    18.0,
                    if playing { Icon::Pause } else { Icon::Play },
                    theme::ON_ACCENT,
                );
                if r.on_hover_text(if playing { "Pausar (espaço)" } else { "Continuar (espaço)" }).clicked() {
                    self.toggle_pause(ctx, cams);
                }
                for (label, d) in [("+10 s", 10.0), ("+1 min", 60.0)] {
                    if ui.button(label).clicked() {
                        jump = Some(d);
                    }
                }
                if let Some(d) = jump {
                    self.seek(ctx, cams, self.pos + d);
                }
            });
            let (size, l) = group(240.0);
            ui.allocate_ui_with_layout(size, l, |ui| {
                ui.separator();
                ui.colored_label(theme::MUTED, "Velocidade");
                for s in [1, 2, 4] {
                    if theme::choice(ui, &format!("{s}x"), self.speed == s).clicked() && self.speed != s {
                        self.set_speed(ctx, cams, s);
                    }
                }
            });
            let (size, l) = group(195.0);
            ui.allocate_ui_with_layout(size, l, |ui| {
                ui.separator();
                ui.colored_label(theme::MUTED, "Ir para");
                let hint = egui::TextEdit::singleline(&mut self.goto)
                    .hint_text(theme::hint("hh:mm"))
                    .desired_width(64.0)
                    .margin(egui::Margin::symmetric(8, 7));
                let field = ui.add(hint);
                let enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                if ui.button("Ir").clicked() || enter {
                    match parse_time(&self.goto) {
                        Some(t) => {
                            self.goto.clear();
                            self.seek(ctx, cams, t);
                            self.center();
                        }
                        None => self.msg = "Horário inválido. Digite, por exemplo, 14:35.".into(),
                    }
                }
            });
            // Encosta na direita quando sobra espaço.
            let (size, l) = group(300.0);
            let spare = ui.available_size_before_wrap().x - size.x - 16.0;
            if spare > 0.0 {
                ui.add_space(spare);
            }
            ui.allocate_ui_with_layout(size, l, |ui| {
                ui.colored_label(theme::MUTED, "Mostrar");
                for (label, span) in [("Dia", DAY), ("6 h", 21_600.0), ("1 h", 3600.0), ("10 min", 600.0)] {
                    if theme::choice(ui, label, (self.span - span).abs() < 1.0).clicked() {
                        self.span = span;
                        self.center();
                    }
                }
            });
        });
    }

    /// Marcar início e fim no horário que está na tela, e salvar em vídeo.
    fn clip_bar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, cam: &Camera, jobs: &mut Jobs) {
        ui.horizontal_wrapped(|ui| {
            let tip = "Para salvar um trecho em vídeo: ele começa no horário que está na tela";
            if ui.button("Marcar início").on_hover_text(tip).clicked() {
                let a = self.pos.floor();
                self.mark = (Some(a), self.mark.1.filter(|b| *b > a));
            }
            let end = ui.add_enabled(self.mark.0.is_some_and(|a| self.pos > a), egui::Button::new("Marcar fim"));
            let end = end.on_hover_text("O trecho termina no horário que está na tela");
            if end.on_disabled_hover_text("Primeiro marque o início; depois vá até o horário do fim").clicked() {
                self.mark.1 = Some(self.pos.ceil());
            }
            match self.mark {
                (Some(a), Some(b)) => {
                    let secs = (b - a) as u32;
                    let size = if secs < 60 { format!("{secs} s") } else { format!("{} min {} s", secs / 60, secs % 60) };
                    ui.label(format!("{} até {} ({size})", hms(a), hms(b)));
                    if b - a > MAX_CLIP {
                        ui.colored_label(theme::DANGER, "O máximo é 2 horas por vez.");
                    } else if ui.add_enabled_ui(!jobs.busy(), |ui| theme::primary(ui, "Salvar vídeo")).inner.clicked() {
                        // Sem a lista de trechos gravados, tenta o período inteiro.
                        let known = self.search == Search::Ready;
                        let parts = if known { jobs::recorded_parts(&self.segments, a, b) } else { vec![(a, b)] };
                        if parts.is_empty() {
                            jobs.fail("Esta câmera não tem gravação no trecho marcado.");
                        } else {
                            jobs.export(ctx, Clip { camera: cam.name.clone(), base: cam.playback_base.clone(), date: self.date, parts });
                        }
                    }
                }
                (Some(a), None) => drop(ui.label(format!("Começa às {}", hms(a)))),
                _ => {}
            }
            if self.mark.0.is_some() && theme::icon_button(ui, Icon::Close, vec2(34.0, 32.0), "Desmarcar o trecho").clicked() {
                self.mark = (None, None);
            }
        });
    }

    fn timeline(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, cams: &[Camera]) {
        let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 84.0), Sense::click_and_drag());
        let r = r.on_hover_cursor(egui::CursorIcon::PointingHand);
        let p = ui.painter_at(rect);
        let track = Rect::from_min_max(pos2(rect.left(), rect.top() + 28.0), pos2(rect.right(), rect.bottom() - 22.0));
        let time_at = |x: f32, left: f32, span: f32| left + (x - rect.left()) / rect.width() * span;

        // Rodinha: aproxima a linha do tempo no ponto do cursor.
        let scroll = ui.input(|i| i.smooth_scroll_delta.y);
        if let (Some(h), true) = (r.hover_pos(), scroll != 0.0) {
            let t = time_at(h.x, self.left, self.span);
            self.span = (self.span * (-scroll * 0.005).exp()).clamp(600.0, DAY);
            self.left = t - (h.x - rect.left()) / rect.width() * self.span;
            self.clamp_window();
        }
        let (left, span) = (self.left, self.span);
        let x_of = |t: f32| rect.left() + (t - left) / span * rect.width();

        p.rect_filled(track, 4.0, theme::CELL);
        for &(a, b) in &self.segments {
            if b > left && a < left + span {
                let s = Rect::from_min_max(
                    pos2(x_of(a).max(rect.left()), track.top()),
                    pos2(x_of(b).min(rect.right()), track.bottom()),
                );
                p.rect_filled(s, 0.0, theme::RECORDED.gamma_multiply(0.75));
            }
        }
        if let Some(a) = self.mark.0 {
            let (x1, x2) = (x_of(a), x_of(self.mark.1.unwrap_or(a)));
            let m = Rect::from_min_max(pos2(x1, track.top()), pos2(x2.max(x1 + 2.0), track.bottom())).intersect(track);
            if m.is_positive() {
                p.rect_filled(m, 0.0, theme::ACCENT.gamma_multiply(0.45));
                p.rect_stroke(m, 0.0, Stroke::new(2.0_f32, theme::ACCENT), egui::StrokeKind::Inside);
            }
        }
        match &self.search {
            Search::Loading => {
                p.text(
                    track.center(),
                    Align2::CENTER_CENTER,
                    "Procurando gravações...",
                    FontId::proportional(13.0),
                    theme::MUTED,
                );
            }
            Search::Failed(e) => {
                let t = format!("Não consegui listar os trechos gravados ({e}), mas você pode clicar em um horário.");
                p.text(track.center(), Align2::CENTER_CENTER, t, FontId::proportional(13.0), theme::MUTED);
            }
            Search::Ready if self.segments.is_empty() => {
                p.text(
                    track.center(),
                    Align2::CENTER_CENTER,
                    "Sem gravação neste dia",
                    FontId::proportional(13.0),
                    theme::MUTED,
                );
            }
            _ => {}
        }

        let step = [60.0, 120.0, 300.0, 600.0, 900.0, 1800.0, 3600.0, 7200.0, 10_800.0]
            .into_iter()
            .find(|s| s / span * rect.width() >= 64.0)
            .unwrap_or(21_600.0);
        let mut t = (left / step).ceil() * step;
        while t <= left + span {
            let x = x_of(t);
            p.line_segment(
                [pos2(x, track.bottom()), pos2(x, track.bottom() + 5.0)],
                Stroke::new(1.0_f32, theme::MUTED),
            );
            let label = if t >= DAY { "24:00".into() } else { hms(t)[..5].to_string() };
            let align = if x < rect.left() + 18.0 {
                Align2::LEFT_BOTTOM
            } else if x > rect.right() - 18.0 {
                Align2::RIGHT_BOTTOM
            } else {
                Align2::CENTER_BOTTOM
            };
            p.text(pos2(x, rect.bottom()), align, label, FontId::proportional(12.0), theme::MUTED);
            t += step;
        }

        let bubble = |t: f32, color: Color32, text: Color32| {
            let x = x_of(t);
            p.line_segment([pos2(x, rect.top() + 20.0), pos2(x, track.bottom() + 3.0)], Stroke::new(2.0_f32, color));
            let g = p.layout_no_wrap(hms(t), FontId::proportional(13.0), text);
            let half = g.size().x / 2.0 + 7.0;
            let c = pos2(x.clamp(rect.left() + half, rect.right() - half), rect.top() + 11.0);
            p.rect_filled(Rect::from_center_size(c, vec2(half * 2.0, 21.0)), 5.0, color);
            p.galley(c - g.size() / 2.0, g, text);
        };
        if (left..=left + span).contains(&self.pos) && self.scrub.is_none() {
            bubble(self.pos, theme::ACCENT, theme::ON_ACCENT);
        }

        // Clicar ou arrastar escolhe o horário; a gravação abre ao soltar.
        let limit = if self.is_today() { now().1 } else { DAY - 1.0 };
        let at = r.interact_pointer_pos().or(r.hover_pos()).map(|h| time_at(h.x, left, span).clamp(0.0, limit));
        if r.dragged() {
            self.scrub = at;
        }
        if r.drag_stopped() || r.clicked() {
            if let Some(t) = self.scrub.take().or(at) {
                self.pos = t;
                self.seek(ctx, cams, t);
            }
        } else if let Some(t) = at {
            bubble(t, theme::TEXT, theme::BG);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn horarios_digitados() {
        let t = |h: u32, m: u32, s: u32| Some((h * 3600 + m * 60 + s) as f32);
        assert_eq!(parse_time("14:35"), t(14, 35, 0));
        assert_eq!(parse_time(" 14h35 "), t(14, 35, 0));
        assert_eq!(parse_time("1435"), t(14, 35, 0));
        assert_eq!(parse_time("9h"), t(9, 0, 0));
        assert_eq!(parse_time("23:59:58"), t(23, 59, 58));
        for bad in ["", "25:00", "12:60", "abc", "1:2:3:4"] {
            assert_eq!(parse_time(bad), None, "{bad}");
        }
    }

    #[test]
    fn pula_para_onde_ha_gravacao() {
        let s = [(100.0, 200.0), (300.0, 400.0)];
        assert_eq!(snap(&s, 150.0), Some(150.0));
        assert_eq!(snap(&s, 250.0), Some(300.0));
        assert_eq!(snap(&s, 0.0), Some(100.0));
        assert_eq!(snap(&s, 900.0), Some(390.0));
        assert_eq!(snap(&[], 10.0), None);
    }
}
