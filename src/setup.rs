//! Tela de ajustes: acesso ao NVR e quais câmeras aparecem.

use std::sync::mpsc::{channel, Receiver};

use eframe::egui::{self, vec2, RichText};

use crate::config::{CameraCfg, Config};
use crate::{isapi, theme};

struct Row {
    on: bool,
    cam: CameraCfg,
}

type Listing = Result<Vec<(u32, String)>, isapi::ListError>;

pub struct Setup {
    host: String,
    port: String,
    user: String,
    password: String,
    rows: Vec<Row>,
    msg: String,
    is_error: bool,
    rx: Option<Receiver<Listing>>,
}

pub enum Outcome {
    Stay,
    Cancel,
    Save(Config),
}

impl Setup {
    pub fn new(cfg: &Config) -> Self {
        Setup {
            host: cfg.host.clone(),
            port: cfg.port.to_string(),
            user: cfg.user.clone(),
            password: cfg.password.clone(),
            rows: cfg.cameras.iter().map(|c| Row { on: true, cam: c.clone() }).collect(),
            msg: String::new(),
            is_error: false,
            rx: None,
        }
    }

    fn say(&mut self, error: bool, msg: String) {
        self.is_error = error;
        self.msg = msg;
    }

    /// Junta o que veio do NVR com o que já existe: nomes trocados e a ordem são mantidos.
    fn merge(&mut self, list: Vec<(u32, String)>) -> usize {
        let first_time = self.rows.is_empty();
        let mut added = 0;
        for (channel, name) in list {
            let cam = CameraCfg::new(name, channel);
            if !self.rows.iter().any(|r| r.cam.key() == cam.key()) {
                self.rows.push(Row { on: first_time, cam });
                added += 1;
            }
        }
        added
    }

    fn receive(&mut self) {
        let Some(res) = self.rx.as_ref().and_then(|rx| rx.try_recv().ok()) else { return };
        self.rx = None;
        match res {
            Ok(list) => {
                let (total, first) = (list.len(), self.rows.is_empty());
                let added = self.merge(list);
                let extra = match (first, added) {
                    (true, _) => "Ajuste os nomes e salve.".to_string(),
                    (_, 0) => "Nenhuma câmera nova.".to_string(),
                    (_, n) => format!("{n} que não estavam na lista foram para o fim, desmarcadas."),
                };
                self.say(false, format!("{total} câmeras no NVR. {extra}"));
            }
            Err(isapi::ListError::NotSupported(e)) => {
                self.merge((1..=16).map(|n| (n, format!("Câmera {n}"))).collect());
                self.say(false, format!("O NVR não informou as câmeras ({e}). Desmarque os canais que não existem."));
            }
            Err(e) => self.say(true, e.message()),
        }
    }

    pub fn ui(&mut self, ctx: &egui::Context, current: &Config) -> Outcome {
        self.receive();
        let mut out = Outcome::Stay;
        let first_time = current.cameras.is_empty() || current.password.is_empty();
        let pad = |x, y| egui::Margin::symmetric(x, y);
        egui::TopBottomPanel::bottom("setup_actions").frame(theme::bar()).show(ctx, |ui| {
            ui.horizontal(|ui| {
                let can = self.rows.iter().any(|r| r.on) && !self.password.is_empty() && !self.host.trim().is_empty() && !self.user.trim().is_empty();
                if ui.add_enabled_ui(can, |ui| theme::primary(ui, "Salvar").clicked()).inner {
                    let mut cfg = current.clone();
                    cfg.host = self.host.trim().into();
                    cfg.port = self.port.trim().parse().unwrap_or(554);
                    cfg.user = self.user.trim().into();
                    cfg.password = self.password.clone();
                    cfg.cameras = self.rows.iter().filter(|r| r.on).map(|r| r.cam.clone()).collect();
                    match cfg.save().and_then(|_| Config::save_password(&cfg.password)) {
                        Ok(()) => out = Outcome::Save(cfg),
                        Err(e) => self.say(true, e),
                    }
                }
                if !first_time && ui.button("Cancelar").clicked() {
                    out = Outcome::Cancel;
                }
            });
        });
        egui::CentralPanel::default().frame(egui::Frame::new().fill(theme::PANEL).inner_margin(24.0)).show(ctx, |ui| {
            ui.heading(if first_time { "Conectar ao NVR" } else { "Ajustes" });
            if first_time && !current.cameras.is_empty() {
                ui.colored_label(theme::MUTED, "As câmeras já estão prontas: digite a senha e clique em Salvar.");
            }
            ui.add_space(6.0);
            egui::Grid::new("form").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
                let field = |ui: &mut egui::Ui, label: &str, text: &mut String, width: f32, hide: bool| {
                    ui.colored_label(theme::MUTED, label);
                    ui.add(egui::TextEdit::singleline(text).password(hide).desired_width(width).margin(pad(8, 7)));
                    ui.end_row();
                };
                field(ui, "IP do NVR", &mut self.host, 260.0, false);
                field(ui, "Usuário", &mut self.user, 260.0, false);
                field(ui, "Senha", &mut self.password, 260.0, true);
                field(ui, "Porta RTSP", &mut self.port, 70.0, false);
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let can = self.rx.is_none() && !self.host.trim().is_empty() && !self.user.trim().is_empty();
                if ui.add_enabled(can, egui::Button::new("Buscar câmeras no NVR")).clicked() {
                    let (host, user) = (self.host.trim().to_string(), self.user.trim().to_string());
                    let pass = self.password.clone();
                    let (tx, rx) = channel();
                    let ctx = ctx.clone();
                    std::thread::spawn(move || {
                        // A API do NVR fica na porta HTTP (80).
                        let _ = tx.send(isapi::list_channels(&host, 80, &user, &pass));
                        ctx.request_repaint();
                    });
                    self.rx = Some(rx);
                    self.say(false, "Conectando...".into());
                }
                ui.colored_label(if self.is_error { theme::DANGER } else { theme::MUTED }, &self.msg);
            });
            if self.rows.is_empty() {
                return;
            }
            ui.add_space(10.0);
            ui.label(RichText::new("Câmeras").strong());
            ui.colored_label(theme::MUTED, "Desmarque as que não devem aparecer. Clique no nome para mudar.");
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                for r in &mut self.rows {
                    ui.horizontal(|ui| {
                        let channel = format!("Canal {}", r.cam.channel.unwrap_or(1));
                        ui.allocate_ui(vec2(110.0, 30.0), |ui| {
                            ui.set_min_width(110.0);
                            ui.checkbox(&mut r.on, channel);
                        });
                        ui.add(egui::TextEdit::singleline(&mut r.cam.name).desired_width(260.0).margin(pad(8, 6)));
                    });
                }
            });
        });
        out
    }
}
