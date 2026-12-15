//! PIN que trava a organização de uma visão. Olhar é sempre livre; só mudar pede o PIN.

use std::num::NonZeroU32;

use eframe::egui::{self, Key, RichText};
use ring::pbkdf2;

use crate::theme;

pub const DIGITS: usize = 4;

/// Forma guardada na configuração: "sal:resumo". Só evita que o PIN apareça para quem abrir o
/// arquivo; com 4 números, não resiste a quem queira descobri-lo por tentativa.
pub fn seal(pin: &str) -> String {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    let salt = format!("{:x}", now.map_or(0, |d| d.as_nanos()));
    let sum = digest(&salt, pin);
    format!("{salt}:{sum}")
}

/// Abre com o PIN ou, para quem esqueceu, com a senha do administrador. A senha do NVR não serve:
/// os porteiros a conhecem.
pub fn opens(sealed: &str, typed: &str, admin: Option<&str>) -> bool {
    let pin_ok = sealed.split_once(':').is_some_and(|(salt, sum)| digest(salt, typed) == sum);
    pin_ok || admin.is_some_and(|a| is_admin(a, typed))
}

pub const ADMIN_MIN: usize = 6;
const ROUNDS: NonZeroU32 = NonZeroU32::new(300_000).unwrap();

/// Resumo lento (PBKDF2) da senha do administrador, "sal:resumo": ela pode ser usada em outros
/// lugares, então não pode ser fácil de descobrir a partir do arquivo.
pub fn seal_admin(pass: &str) -> Result<String, String> {
    let mut salt = [0u8; 16];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut salt)
        .map_err(|_| "O Windows não gerou um número aleatório.".to_string())?;
    let mut sum = [0u8; 32];
    pbkdf2::derive(pbkdf2::PBKDF2_HMAC_SHA256, ROUNDS, &salt, pass.as_bytes(), &mut sum);
    Ok(format!("{}:{}", to_hex(&salt), to_hex(&sum)))
}

pub fn is_admin(sealed: &str, typed: &str) -> bool {
    let Some((salt, sum)) = sealed.split_once(':').and_then(|(a, b)| Some((from_hex(a)?, from_hex(b)?))) else {
        return false;
    };
    pbkdf2::verify(pbkdf2::PBKDF2_HMAC_SHA256, ROUNDS, &salt, typed.as_bytes(), &sum).is_ok()
}

fn to_hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

fn from_hex(s: &str) -> Option<Vec<u8>> {
    s.as_bytes().chunks(2).map(|c| u8::from_str_radix(std::str::from_utf8(c).ok()?, 16).ok()).collect()
}

fn digest(salt: &str, pin: &str) -> String {
    format!("{:x}", md5::compute(format!("{salt}:{pin}")))
}

#[derive(Clone, Copy, PartialEq)]
pub enum Goal {
    /// Pede o PIN para poder organizar.
    Unlock,
    /// Cria um PIN, ou troca/tira o que existe.
    Change { exists: bool },
}

pub struct Prompt {
    pub goal: Goal,
    view: String,
    text: String,
    error: bool,
    focus: bool,
}

pub enum Answer {
    Stay,
    Cancel,
    Typed(String),
    Remove,
}

impl Prompt {
    pub fn new(goal: Goal, view: &str) -> Self {
        Prompt { goal, view: view.into(), text: String::new(), error: false, focus: true }
    }

    pub fn wrong(&mut self) {
        self.error = true;
        self.text.clear();
        self.focus = true;
    }

    /// `has_admin`: se já existe senha do administrador.
    pub fn ui(&mut self, ctx: &egui::Context, has_admin: bool) -> Answer {
        let mut out = Answer::Stay;
        let unlock = self.goal == Goal::Unlock;
        let modal = egui::Modal::new(egui::Id::new("pin")).frame(egui::Frame::popup(&ctx.style()).inner_margin(18.0)).show(ctx, |ui| {
            ui.set_width(340.0);
            ui.spacing_mut().item_spacing.y = 10.0;
            let (title, help) = match self.goal {
                Goal::Unlock => ("visão travada", "Digite o PIN para organizar esta visão."),
                Goal::Change { exists: false } => ("criar PIN", "Só quem souber o PIN poderá organizar esta visão. Todos continuam podendo ver."),
                Goal::Change { exists: true } => ("trocar PIN", "Digite o novo PIN, ou tire a trava."),
            };
            ui.label(RichText::new(format!("{}: {title}", self.view)).strong().size(18.0));
            ui.label(help);
            let edit = egui::TextEdit::singleline(&mut self.text).password(unlock).desired_width(f32::INFINITY);
            let hint = if unlock { "PIN" } else { "4 números" };
            let r = ui.add(edit.hint_text(hint).margin(egui::Margin::symmetric(8, 7)));
            if self.focus {
                r.request_focus();
                self.focus = false;
            }
            if r.changed() {
                self.error = false;
            }
            if !unlock {
                self.text.retain(|c| c.is_ascii_digit());
                self.text.truncate(DIGITS);
            }
            if self.error {
                ui.colored_label(theme::DANGER, "PIN errado. Tente de novo.");
            }
            let note = match (unlock, has_admin) {
                (true, true) => "Esqueceu? Chame o administrador: a senha dele também abre.",
                (true, false) => "Esqueceu? Fale com o administrador.",
                _ => "Passa a valer quando você clicar em Concluir.",
            };
            ui.colored_label(theme::MUTED, note);
            let ready = if unlock { !self.text.is_empty() } else { self.text.len() == DIGITS };
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            ui.horizontal(|ui| {
                let label = if unlock { "Abrir" } else { "Usar este PIN" };
                let clicked = ui.add_enabled_ui(ready, |ui| theme::primary(ui, label).clicked()).inner;
                if ready && (clicked || enter) {
                    out = Answer::Typed(self.text.clone());
                } else if enter {
                    self.focus = true;
                }
                if ui.button("Cancelar").clicked() {
                    out = Answer::Cancel;
                }
                if self.goal == (Goal::Change { exists: true }) && ui.button(RichText::new("Tirar PIN").color(theme::DANGER)).clicked() {
                    out = Answer::Remove;
                }
            });
        });
        if matches!(out, Answer::Stay) && modal.should_close() {
            out = Answer::Cancel;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abre_com_o_pin_ou_com_a_senha_do_administrador() {
        let s = seal("1234");
        let admin = seal_admin("segredo").unwrap();
        assert!(!admin.contains("segredo"));
        let a = Some(admin.as_str());
        assert!(opens(&s, "1234", a) && opens(&s, "segredo", a) && opens(&s, "1234", None));
        assert!(!opens(&s, "1235", a) && !opens(&s, "", a) && !opens(&s, "segredo", None));
        assert!(!opens("estragado", "1234", None) && !is_admin("estragado", "x") && !is_admin("", ""));
    }
}
