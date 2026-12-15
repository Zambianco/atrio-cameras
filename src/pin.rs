//! PIN que trava a organização de uma visão. Olhar é sempre livre; só mudar pede o PIN.

use eframe::egui::{self, Key, RichText};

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

/// Abre com o PIN ou, para quem esqueceu, com a senha do NVR.
pub fn opens(sealed: &str, typed: &str, master: &str) -> bool {
    let pin_ok = sealed.split_once(':').is_some_and(|(salt, sum)| digest(salt, typed) == sum);
    pin_ok || (!master.is_empty() && typed == master)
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

    pub fn ui(&mut self, ctx: &egui::Context) -> Answer {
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
            let note = if unlock {
                "Esqueceu? A senha do NVR também abre."
            } else {
                "Passa a valer quando você clicar em Concluir."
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
    fn abre_com_o_pin_ou_com_a_senha_do_nvr() {
        let s = seal("1234");
        assert!(!s.contains("1234:") && opens(&s, "1234", "segredo") && opens(&s, "segredo", "segredo"));
        assert!(!opens(&s, "1235", "segredo") && !opens(&s, "", "segredo"));
        assert!(!opens(&s, "", ""), "senha do NVR vazia não pode abrir");
        assert!(!opens("estragado", "1234", ""));
    }
}
