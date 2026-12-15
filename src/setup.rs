//! Tela de ajustes: acesso ao NVR e quais câmeras aparecem.

use std::sync::mpsc::{channel, Receiver};

use eframe::egui::{self, vec2, RichText};

use crate::config::{CameraCfg, Config};
use crate::{backup, isapi, pin, theme};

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
    admin: Option<AdminForm>,
    admin_msg: &'static str,
    /// Senha do administrador sendo digitada para poder restaurar.
    restore: Option<String>,
    backup_msg: Result<String, String>,
}

/// Criar ou trocar a senha do administrador.
#[derive(Default)]
struct AdminForm {
    current: String,
    new: String,
    repeat: String,
    error: String,
}

impl AdminForm {
    /// Confere o que foi digitado e devolve o resumo da senha nova.
    fn check(&self, sealed: Option<&str>) -> Result<String, String> {
        if sealed.is_some_and(|s| !pin::is_admin(s, &self.current)) {
            return Err("A senha atual está errada.".into());
        }
        if self.new.chars().count() < pin::ADMIN_MIN {
            return Err(format!("Use pelo menos {} letras ou números.", pin::ADMIN_MIN));
        }
        if self.new != self.repeat {
            return Err("As duas senhas novas não são iguais.".into());
        }
        pin::seal_admin(&self.new)
    }
}

pub enum Outcome {
    Stay,
    Cancel,
    /// Senha do administrador criada ou trocada (já salva); a tela continua aberta.
    Admin(String),
    /// Backup restaurado (já salvo).
    Restored(Config),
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
            admin: None,
            admin_msg: "",
            restore: None,
            backup_msg: Ok(String::new()),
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

    /// Devolve o resumo da senha nova, já salvo.
    fn admin_ui(&mut self, ui: &mut egui::Ui, current: &Config) -> Option<String> {
        let exists = current.admin.is_some();
        ui.label(RichText::new("Senha do administrador").strong());
        ui.colored_label(theme::MUTED, "Abre as visões travadas quando alguém esquece o PIN. Não use a senha do NVR.");
        let Some(form) = &mut self.admin else {
            ui.horizontal(|ui| {
                if ui.button(if exists { "Trocar senha" } else { "Criar senha" }).clicked() {
                    self.admin = Some(AdminForm::default());
                    self.admin_msg = "";
                }
                ui.colored_label(theme::MUTED, self.admin_msg);
            });
            return None;
        };
        egui::Grid::new("admin").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
            let mut field = |label: &str, text: &mut String| {
                ui.colored_label(theme::MUTED, label);
                let edit = egui::TextEdit::singleline(text).password(true).desired_width(260.0);
                ui.add(edit.margin(egui::Margin::symmetric(8, 7)));
                ui.end_row();
            };
            if exists {
                field("Senha atual", &mut form.current);
            }
            field("Senha nova", &mut form.new);
            field("Repita a nova", &mut form.repeat);
        });
        let (mut confirm, mut cancel) = (false, false);
        ui.horizontal(|ui| {
            confirm = ui.button("Guardar senha").clicked();
            cancel = ui.button("Desistir").clicked();
            ui.colored_label(theme::DANGER, &form.error);
        });
        if cancel {
            self.admin = None;
        } else if confirm {
            let saved = form.check(current.admin.as_deref()).and_then(|sealed| {
                Config { admin: Some(sealed.clone()), ..current.clone() }.save()?;
                Ok(sealed)
            });
            match saved {
                Ok(sealed) => {
                    self.admin = None;
                    self.admin_msg = "Senha guardada.";
                    return Some(sealed);
                }
                Err(e) => form.error = e,
            }
        }
        None
    }

    /// Devolve a configuração restaurada, já salva.
    fn backup_ui(&mut self, ui: &mut egui::Ui, current: &Config) -> Option<Config> {
        ui.label(RichText::new("Backup").strong());
        let help = "Guarda câmeras, visões, PINs e a senha do administrador. A senha do NVR não vai junto.";
        ui.colored_label(theme::MUTED, help);
        let mut pick = false;
        if let Some(typed) = &mut self.restore {
            let mut cancel = false;
            ui.horizontal(|ui| {
                let edit = egui::TextEdit::singleline(typed).password(true).desired_width(200.0);
                ui.add(edit.hint_text("Senha do administrador").margin(egui::Margin::symmetric(8, 7)));
                pick = ui.button("Escolher arquivo").clicked();
                cancel = ui.button("Desistir").clicked();
            });
            if pick && !current.admin.as_deref().is_some_and(|a| pin::is_admin(a, typed)) {
                pick = false;
                self.backup_msg = Err("Senha do administrador errada.".into());
            }
            if pick || cancel {
                self.restore = None;
                self.backup_msg = Ok(String::new());
            }
        } else {
            ui.horizontal(|ui| {
                if !current.cameras.is_empty() && ui.button("Salvar backup").clicked() {
                    if let Some(res) = backup::export(current) {
                        self.backup_msg = res;
                    }
                }
                if ui.button("Restaurar backup").clicked() {
                    self.backup_msg = Ok(String::new());
                    // Sem isto, bastaria restaurar um arquivo alterado para tirar as travas.
                    match current.admin {
                        Some(_) => self.restore = Some(String::new()),
                        None => pick = true,
                    }
                }
            });
        }
        let mut restored = None;
        if pick {
            match backup::import(current) {
                Some(Ok(cfg)) => restored = Some(cfg),
                Some(Err(e)) => self.backup_msg = Err(e),
                None => {}
            }
        }
        match &self.backup_msg {
            Ok(m) if m.is_empty() => {}
            Ok(m) => drop(ui.colored_label(theme::MUTED, m)),
            Err(e) => drop(ui.colored_label(theme::DANGER, e)),
        }
        restored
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
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(390.0);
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
                    });
                    if !self.msg.is_empty() {
                        ui.colored_label(if self.is_error { theme::DANGER } else { theme::MUTED }, &self.msg);
                    }
                });
                ui.vertical(|ui| {
                    if !first_time {
                        if let Some(sealed) = self.admin_ui(ui, current) {
                            out = Outcome::Admin(sealed);
                        }
                        ui.add_space(10.0);
                    }
                    if let Some(cfg) = self.backup_ui(ui, current) {
                        out = Outcome::Restored(cfg);
                    }
                });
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
