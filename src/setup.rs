//! Tela de ajustes: acesso ao NVR, quais câmeras aparecem, segurança e backup.

use std::sync::mpsc::{channel, Receiver};

use chrono::Local;
use eframe::egui::{self, pos2, vec2, Color32, Rect, RichText, Sense};
use qrcode::QrCode;

use crate::backup::{self, Daily};
use crate::config::{CameraCfg, Config};
use crate::pin::{self, Answer, Goal, Prompt};
use crate::{guard, isapi, jobs, log, theme};

struct Row {
    on: bool,
    cam: CameraCfg,
}

type Listing = Result<Vec<(u32, String)>, isapi::ListError>;

/// O que fazer depois que a senha do administrador for conferida.
#[derive(Clone, Copy)]
enum After {
    ChangePassword,
    Restore,
    EnableCode,
    DisableCode,
}

pub struct Setup {
    host: String,
    port: String,
    user: String,
    password: String,
    rows: Vec<Row>,
    msg: String,
    is_error: bool,
    rx: Option<Receiver<Listing>>,
    ask: Option<(Prompt, After)>,
    admin: Option<AdminForm>,
    phone: Option<PhoneForm>,
    /// A recuperação da senha pelo celular está ativada.
    has_code: bool,
    security_msg: Result<&'static str, String>,
    backup_msg: Result<String, String>,
}

/// Criar ou trocar a senha do administrador.
#[derive(Default)]
struct AdminForm {
    new: String,
    repeat: String,
    error: String,
}

impl AdminForm {
    /// Confere o que foi digitado e devolve o resumo da senha nova.
    fn check(&self) -> Result<String, String> {
        if self.new.chars().count() < pin::ADMIN_MIN {
            return Err(format!("Use pelo menos {} letras ou números.", pin::ADMIN_MIN));
        }
        if self.new != self.repeat {
            return Err("As duas senhas não são iguais.".into());
        }
        pin::seal_admin(&self.new)
    }
}

/// Ativar a recuperação pelo celular: só vale depois de digitar um código certo.
struct PhoneForm {
    secret: String,
    qr: QrCode,
    code: String,
    error: String,
}

impl PhoneForm {
    fn new() -> Result<Self, String> {
        let secret = guard::new_secret()?;
        let qr = QrCode::new(guard::qr_text(&secret)).map_err(|e| e.to_string())?;
        Ok(PhoneForm { secret, qr, code: String::new(), error: String::new() })
    }

    fn paint_qr(&self, ui: &mut egui::Ui) {
        const DOT: f32 = 4.0;
        const MARGIN: f32 = 4.0 * DOT;
        let n = self.qr.width();
        let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(n as f32 * DOT + 2.0 * MARGIN), Sense::hover());
        ui.painter().rect_filled(rect, 0.0, Color32::WHITE);
        for (i, c) in self.qr.to_colors().into_iter().enumerate() {
            if c == qrcode::Color::Dark {
                let at = rect.min + vec2(MARGIN + (i % n) as f32 * DOT, MARGIN + (i / n) as f32 * DOT);
                ui.painter().rect_filled(Rect::from_min_size(pos2(at.x, at.y), vec2(DOT, DOT)), 0.0, Color32::BLACK);
            }
        }
    }
}

pub enum Outcome {
    Stay,
    Cancel,
    /// Senha do administrador ou pasta do backup mudou (já salvo); a tela continua aberta.
    Changed(Config),
    /// Backup restaurado (já salvo).
    Restored(Config),
    Save(Config),
}

fn title(ui: &mut egui::Ui, text: &str, help: &str) {
    ui.label(RichText::new(text).strong());
    ui.colored_label(theme::MUTED, help);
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
            ask: None,
            admin: None,
            phone: None,
            has_code: Config::load_2fa().is_some(),
            security_msg: Ok(""),
            backup_msg: Ok(String::new()),
        }
    }

    /// Quem entrou pelo celular esqueceu a senha: já abre a criação de outra.
    pub fn new_password(&mut self) {
        self.admin = Some(AdminForm::default());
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

    /// Pede a senha do administrador (se houver uma) antes de continuar.
    fn ask_first(&mut self, title: &str, after: After, current: &Config) -> Option<Config> {
        self.security_msg = Ok("");
        self.backup_msg = Ok(String::new());
        if current.admin.is_none() {
            return self.go(after, current);
        }
        self.ask = Some((Prompt::new(Goal::Admin, title, current.admin.clone()), after));
        None
    }

    /// Devolve a configuração restaurada, se foi isso que a pessoa pediu.
    fn go(&mut self, after: After, current: &Config) -> Option<Config> {
        match after {
            After::ChangePassword => self.new_password(),
            After::EnableCode => match PhoneForm::new() {
                Ok(f) => self.phone = Some(f),
                Err(e) => self.security_msg = Err(e),
            },
            After::DisableCode => match Config::save_2fa(None) {
                Ok(()) => (self.has_code, self.security_msg) = (false, Ok("Recuperação pelo celular desativada.")),
                Err(e) => self.security_msg = Err(e),
            },
            After::Restore => match backup::import(current) {
                Some(Ok(cfg)) => return Some(cfg),
                Some(Err(e)) => self.backup_msg = Err(e),
                None => {}
            },
        }
        None
    }

    /// Devolve o resumo da senha nova.
    fn admin_form(&mut self, ui: &mut egui::Ui) -> Option<String> {
        let form = self.admin.as_mut()?;
        egui::Grid::new("admin").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
            for (label, text) in [("Senha nova", &mut form.new), ("Repita a nova", &mut form.repeat)] {
                ui.colored_label(theme::MUTED, label);
                let edit = egui::TextEdit::singleline(text).password(true).desired_width(220.0);
                ui.add(edit.margin(egui::Margin::symmetric(8, 7)));
                ui.end_row();
            }
        });
        let (mut sealed, mut cancel) = (None, false);
        ui.horizontal(|ui| {
            if ui.button("Guardar senha").clicked() {
                match form.check() {
                    Ok(s) => sealed = Some(s),
                    Err(e) => form.error = e,
                }
            }
            cancel = ui.button("Desistir").clicked();
        });
        if !form.error.is_empty() {
            ui.colored_label(theme::DANGER, &form.error);
        }
        if cancel || sealed.is_some() {
            self.admin = None;
        }
        sealed
    }

    fn phone_form(&mut self, ui: &mut egui::Ui) {
        let Some(form) = &mut self.phone else { return };
        ui.label("1. No celular, abra o Google Authenticator ou o Microsoft Authenticator e leia este código:");
        form.paint_qr(ui);
        ui.colored_label(theme::MUTED, "Ou digite esta chave no aplicativo:");
        let groups: Vec<_> = form.secret.as_bytes().chunks(4).map(|c| String::from_utf8_lossy(c)).collect();
        ui.label(RichText::new(groups.join(" ")).monospace());
        ui.label("2. Digite os 6 números que o aplicativo mostrar:");
        let mut cancel = false;
        let mut done = false;
        ui.horizontal(|ui| {
            let edit = egui::TextEdit::singleline(&mut form.code).desired_width(90.0).hint_text(theme::hint("000000"));
            ui.add(edit.margin(egui::Margin::symmetric(8, 7)));
            if ui.button("Ativar").clicked() {
                if !guard::check_code(&form.secret, &form.code) {
                    form.error = "Código errado. Confira se a hora do PC e a do celular estão certas.".into();
                } else {
                    match Config::save_2fa(Some(&form.secret)) {
                        Ok(()) => done = true,
                        Err(e) => form.error = e,
                    }
                }
            }
            cancel = ui.button("Desistir").clicked();
        });
        if !form.error.is_empty() {
            ui.colored_label(theme::DANGER, &form.error);
        }
        if done {
            (self.has_code, self.security_msg) = (true, Ok("Recuperação pelo celular ativada. Se esquecer a senha, use o celular para criar outra."));
        }
        if done || cancel {
            self.phone = None;
        }
    }

    /// Devolve a configuração com a senha nova, já salva.
    fn security_ui(&mut self, ui: &mut egui::Ui, current: &Config) -> Option<Config> {
        let exists = current.admin.is_some();
        title(ui, "Senha do administrador", "Protege estes Ajustes e abre as visões travadas quando alguém esquece o PIN. Não use a senha do NVR.");
        if !exists {
            ui.colored_label(theme::DANGER, "Sem esta senha, qualquer pessoa pode mudar os Ajustes.");
        } else if !self.has_code && self.phone.is_none() {
            ui.colored_label(theme::MUTED, "Para não ficar sem acesso se esquecer a senha, ative a recuperação pelo celular.");
        }
        if let Some(sealed) = self.admin_form(ui) {
            let cfg = Config { admin: Some(sealed), ..current.clone() };
            match cfg.save() {
                Ok(()) => {
                    self.security_msg = Ok("Senha guardada.");
                    return Some(cfg);
                }
                Err(e) => self.security_msg = Err(e),
            }
        }
        self.phone_form(ui);
        if self.admin.is_some() || self.phone.is_some() {
            return None;
        }
        let mut pick = None;
        ui.horizontal_wrapped(|ui| {
            if ui.button(if exists { "Trocar senha" } else { "Criar senha" }).clicked() {
                pick = Some(("Trocar a senha", After::ChangePassword));
            }
            let tip = "Se a senha for esquecida ou bloqueada, um aplicativo no celular do administrador permite criar outra";
            if exists && !self.has_code && ui.button("Ativar recuperação pelo celular").on_hover_text(tip).clicked() {
                pick = Some(("Ativar a recuperação", After::EnableCode));
            }
            if exists && self.has_code && ui.button("Desativar recuperação pelo celular").on_hover_text(tip).clicked() {
                pick = Some(("Desativar a recuperação", After::DisableCode));
            }
        });
        match &self.security_msg {
            Ok("") => {}
            Ok(m) => drop(ui.colored_label(theme::MUTED, *m)),
            Err(e) => drop(ui.colored_label(theme::DANGER, e)),
        }
        if let Some((title, after)) = pick {
            self.ask_first(title, after, current);
        }
        None
    }

    fn backup_ui(&mut self, ui: &mut egui::Ui, current: &Config, daily: &Daily) -> Outcome {
        let mut out = Outcome::Stay;
        title(ui, "Backup", "Guarda câmeras, visões, PINs e a senha do administrador. A senha do NVR e a recuperação pelo celular não vão junto.");
        let ready = !current.cameras.is_empty();
        ui.horizontal(|ui| {
            if ready && ui.button("Salvar backup").clicked() {
                if let Some(res) = backup::export(current) {
                    self.backup_msg = res;
                }
            }
            // Sem pedir a senha, bastaria restaurar um arquivo alterado para tirar as travas.
            if ui.button("Restaurar backup").clicked() {
                if let Some(cfg) = self.ask_first("Restaurar backup", After::Restore, current) {
                    out = Outcome::Restored(cfg);
                }
            }
        });
        match &self.backup_msg {
            Ok(m) if m.is_empty() => {}
            Ok(m) => drop(ui.colored_label(theme::MUTED, m)),
            Err(e) => drop(ui.colored_label(theme::DANGER, e)),
        }
        if !ready {
            return out;
        }
        ui.add_space(10.0);
        title(ui, "Backup diário", "Uma vez por dia, salva o backup na pasta escolhida e apaga o do dia anterior. De preferência, use outro disco ou uma pasta da rede.");
        if let Some(dir) = &current.backup_dir {
            ui.label(dir);
            match (&daily.error, daily.last) {
                (Some(e), _) => drop(ui.colored_label(theme::DANGER, format!("Não está sendo feito. {e}"))),
                (None, Some(l)) => {
                    let day = if l.date() == Local::now().date_naive() { "hoje".to_string() } else { l.format("%d/%m/%Y").to_string() };
                    ui.colored_label(theme::MUTED, format!("Último backup: {day}, às {}.", l.format("%H:%M")));
                }
                (None, None) => drop(ui.colored_label(theme::MUTED, "Fazendo o primeiro backup...")),
            }
        }
        let on = current.backup_dir.is_some();
        let mut dir = None;
        ui.horizontal(|ui| {
            if ui.button(if on { "Trocar pasta" } else { "Escolher pasta" }).clicked() {
                dir = backup::pick_dir().map(Some);
            }
            if on && ui.button("Desligar").clicked() {
                dir = Some(None);
            }
        });
        if let Some(backup_dir) = dir {
            let cfg = Config { backup_dir, ..current.clone() };
            match cfg.save() {
                Ok(()) => out = Outcome::Changed(cfg),
                Err(e) => self.backup_msg = Err(e),
            }
        }
        out
    }

    fn nvr_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let pad = |x, y| egui::Margin::symmetric(x, y);
        egui::Grid::new("form").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
            let field = |ui: &mut egui::Ui, label: &str, text: &mut String, width: f32, hide: bool| {
                ui.colored_label(theme::MUTED, label);
                ui.add(egui::TextEdit::singleline(text).password(hide).desired_width(width).margin(pad(8, 7)));
                ui.end_row();
            };
            field(ui, "IP do NVR", &mut self.host, 240.0, false);
            field(ui, "Usuário", &mut self.user, 240.0, false);
            field(ui, "Senha", &mut self.password, 240.0, true);
            field(ui, "Porta RTSP", &mut self.port, 70.0, false);
        });
        ui.add_space(4.0);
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
        if !self.msg.is_empty() {
            ui.colored_label(if self.is_error { theme::DANGER } else { theme::MUTED }, &self.msg);
        }
        if self.rows.is_empty() {
            return;
        }
        ui.add_space(10.0);
        title(ui, "Câmeras", "Desmarque as que não devem aparecer. Clique no nome para mudar.");
        for r in &mut self.rows {
            ui.horizontal(|ui| {
                let channel = format!("Canal {}", r.cam.channel.unwrap_or(1));
                ui.allocate_ui(vec2(110.0, 30.0), |ui| {
                    ui.set_min_width(110.0);
                    ui.checkbox(&mut r.on, channel);
                });
                ui.add(egui::TextEdit::singleline(&mut r.cam.name).desired_width(220.0).margin(pad(8, 6)));
            });
        }
    }

    pub fn ui(&mut self, ctx: &egui::Context, current: &Config, daily: &Daily) -> Outcome {
        self.receive();
        let mut out = Outcome::Stay;
        let first_time = current.cameras.is_empty() || current.password.is_empty();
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
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(370.0);
                        self.nvr_ui(ui, ctx);
                    });
                    ui.add_space(24.0);
                    ui.vertical(|ui| {
                        ui.set_width((ui.available_width() - 16.0).min(560.0));
                        if !first_time {
                            if let Some(cfg) = self.security_ui(ui, current) {
                                out = Outcome::Changed(cfg);
                            }
                            ui.add_space(14.0);
                        }
                        match self.backup_ui(ui, current, daily) {
                            Outcome::Stay => {}
                            o => out = o,
                        }
                        ui.add_space(14.0);
                        title(ui, "Registro de problemas", "Quedas de câmeras e erros ficam anotados num arquivo, para investigar depois.");
                        if ui.add_enabled(log::path().exists(), egui::Button::new("Mostrar arquivo")).clicked() {
                            jobs::show_in_folder(&log::path());
                        }
                        ui.add_space(6.0);
                        ui.colored_label(theme::MUTED, format!("Atrio-camera {}", env!("CARGO_PKG_VERSION")));
                    });
                });
            });
        });
        if let Some((p, after)) = &mut self.ask {
            let after = *after;
            match p.ui(ctx) {
                Answer::Granted => {
                    self.ask = None;
                    if let Some(cfg) = self.go(after, current) {
                        out = Outcome::Restored(cfg);
                    }
                }
                Answer::Recovered => {
                    self.ask = None;
                    self.new_password();
                }
                Answer::Cancel => self.ask = None,
                _ => {}
            }
        }
        out
    }
}
