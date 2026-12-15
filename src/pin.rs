//! PIN que trava a organização de uma visão. Olhar é sempre livre; só mudar pede o PIN.

use std::num::NonZeroU32;

use eframe::egui::{self, Key, RichText};
use ring::pbkdf2;

use crate::guard::{self, Attempts, Guard};
use crate::signature::{from_hex, to_hex};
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

/// Se o PIN é este. As tentativas são contadas em guard.rs.
pub fn matches(sealed: &str, typed: &str) -> bool {
    sealed.split_once(':').is_some_and(|(salt, sum)| digest(salt, typed) == sum)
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

fn digest(salt: &str, pin: &str) -> String {
    format!("{:x}", md5::compute(format!("{salt}:{pin}")))
}

/// O que a janelinha está pedindo.
#[derive(Clone, PartialEq)]
pub enum Goal {
    /// PIN da visão (ou a senha do administrador) para poder organizar.
    Unlock(String),
    /// Cria um PIN, ou troca/tira o que existe.
    Change { exists: bool },
    /// Só a senha do administrador.
    Admin,
}

pub struct Prompt {
    goal: Goal,
    title: String,
    /// Resumo da senha do administrador, se existir.
    admin: Option<String>,
    guard: Guard,
    tries: Tries,
    text: String,
    /// Digitando o código do celular, para recuperar a senha do administrador.
    recovering: bool,
    error: String,
    focus: bool,
}

/// Situação das tentativas, relida a cada erro.
#[derive(Default)]
struct Tries {
    pin: Attempts,
    admin: Attempts,
    code: Attempts,
}

pub enum Answer {
    Stay,
    Cancel,
    /// PIN ou senha conferidos.
    Granted,
    /// Entrou pelo celular: deve criar uma senha nova.
    Recovered,
    NewPin(String),
    Remove,
}

impl Prompt {
    pub fn new(goal: Goal, title: &str, admin: Option<String>) -> Self {
        let mut p = Prompt {
            goal,
            title: title.into(),
            admin,
            guard: Guard::here(),
            tries: Tries::default(),
            text: String::new(),
            recovering: false,
            error: String::new(),
            focus: true,
        };
        p.refresh();
        p
    }

    fn refresh(&mut self) {
        self.tries = Tries {
            pin: if let Goal::Unlock(sealed) = &self.goal { self.guard.pin(sealed) } else { Attempts::default() },
            admin: self.guard.admin(),
            code: self.guard.code(),
        };
        // Senha bloqueada: só o celular abre.
        self.recovering |= self.goal == Goal::Admin && self.admin_locked();
    }

    fn admin_locked(&self) -> bool {
        self.tries.admin.locked() && self.guard.can_recover()
    }

    fn submit(&mut self) -> Answer {
        let now = guard::now();
        if self.recovering {
            return match self.guard.try_code(&self.text, now) {
                Ok(()) => Answer::Recovered,
                Err(e) => self.refuse(e),
            };
        }
        let res = match (&self.goal, &self.admin) {
            (Goal::Change { .. }, _) => return Answer::NewPin(self.text.clone()),
            (Goal::Unlock(sealed), admin) => self.guard.try_pin(sealed, admin.as_deref(), &self.text, now),
            (Goal::Admin, Some(admin)) => self.guard.try_admin(admin, &self.text, now),
            (Goal::Admin, None) => Ok(()),
        };
        match res {
            Ok(()) => Answer::Granted,
            Err(e) => self.refuse(e),
        }
    }

    fn refuse(&mut self, error: String) -> Answer {
        self.error = error;
        self.text.clear();
        self.focus = true;
        self.refresh();
        Answer::Stay
    }

    /// O que impede de tentar agora, com a contagem do tempo.
    fn blocked(&self) -> Option<String> {
        let now = guard::now();
        let (pin, admin) = (self.tries.pin, self.tries.admin.wait(now));
        if self.recovering {
            let wait = self.tries.code.wait(now);
            return (wait > 0).then(|| format!("Muitos erros. Aguarde {} para digitar outro código.", guard::clock(wait)));
        }
        if matches!(self.goal, Goal::Unlock(_)) && self.admin_locked() && (pin.locked() || self.text.chars().count() > DIGITS) {
            return Some("A senha do administrador está bloqueada. Ele precisa abrir os Ajustes com o celular para liberar.".into());
        }
        let admin_wait = (admin > 0).then(|| format!("Muitos erros. Aguarde {} para usar a senha do administrador.", guard::clock(admin)));
        match self.goal {
            Goal::Change { .. } => None,
            Goal::Admin => admin_wait,
            Goal::Unlock(_) if pin.locked() && self.admin.is_some() => {
                let text = format!("PIN bloqueado depois de {} erros.", guard::LOCK);
                Some(admin_wait.map_or(text.clone(), |w| format!("{text} {w}")))
            }
            Goal::Unlock(_) if self.text.chars().count() > DIGITS => admin_wait,
            Goal::Unlock(_) if pin.wait(now) > 0 => Some(format!("Muitos erros. Aguarde {} para tentar o PIN de novo.", guard::clock(pin.wait(now)))),
            Goal::Unlock(_) => None,
        }
    }

    pub fn ui(&mut self, ctx: &egui::Context) -> Answer {
        let mut out = Answer::Stay;
        let changing = matches!(self.goal, Goal::Change { .. });
        let mut submit = false;
        let modal = egui::Modal::new(egui::Id::new("pin")).frame(egui::Frame::popup(&ctx.style()).inner_margin(18.0)).show(ctx, |ui| {
            ui.set_width(340.0);
            ui.spacing_mut().item_spacing.y = 10.0;
            // PIN bloqueado: daqui em diante é só a senha do administrador.
            let locked = self.tries.pin.locked() && self.admin.is_some();
            let (title, help) = match self.goal {
                Goal::Unlock(_) if locked => (": visão travada", "Digite a senha do administrador para organizar esta visão."),
                Goal::Unlock(_) => (": visão travada", "Digite o PIN para organizar esta visão."),
                Goal::Change { exists: false } => (": criar PIN", "Só quem souber o PIN poderá organizar esta visão. Todos continuam podendo ver."),
                Goal::Change { exists: true } => (": trocar PIN", "Digite o novo PIN, ou tire a trava."),
                Goal::Admin if self.recovering => (": recuperar acesso", "Digite os 6 números que o aplicativo autenticador mostra no celular do administrador. Depois, você cria uma senha nova."),
                Goal::Admin => ("", "Digite a senha do administrador."),
            };
            ui.label(RichText::new(format!("{}{title}", self.title)).strong().size(18.0));
            ui.label(help);
            let hint = match self.goal {
                Goal::Unlock(_) if !locked => "PIN",
                Goal::Change { .. } => "4 números",
                _ if self.recovering => "Código do celular",
                _ => "Senha do administrador",
            };
            let edit = egui::TextEdit::singleline(&mut self.text).password(!changing && !self.recovering).desired_width(f32::INFINITY);
            let r = ui.add(edit.hint_text(theme::hint(hint)).margin(egui::Margin::symmetric(8, 7)));
            if self.focus {
                r.request_focus();
                self.focus = false;
            }
            let typed = r.changed();
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if typed {
                self.error.clear();
            }
            if changing {
                self.text.retain(|c| c.is_ascii_digit());
                self.text.truncate(DIGITS);
            }
            for text in [Some(self.error.clone()).filter(|e| !e.is_empty()), self.blocked()].into_iter().flatten() {
                ui.colored_label(theme::DANGER, text);
            }
            let note = match (&self.goal, self.admin.is_some()) {
                (Goal::Unlock(_), true) if locked => "Todos continuam podendo ver esta visão.",
                (Goal::Unlock(_), true) => "Esqueceu? Chame o administrador: a senha dele também abre.",
                (Goal::Unlock(_), false) => "Esqueceu? Fale com o administrador.",
                (Goal::Change { .. }, _) => "Passa a valer quando você clicar em Concluir.",
                (Goal::Admin, _) if self.admin_locked() => "A senha foi bloqueada depois de 10 erros.",
                (Goal::Admin, _) => "Sem a senha, as câmeras e as gravações continuam funcionando.",
            };
            ui.colored_label(theme::MUTED, note);
            let ready = if changing { self.text.len() == DIGITS } else { !self.text.is_empty() };
            ui.horizontal(|ui| {
                let label = if changing { "Usar este PIN" } else { "Abrir" };
                let clicked = ui.add_enabled_ui(ready, |ui| theme::primary(ui, label).clicked()).inner;
                submit = ready && (clicked || enter);
                self.focus |= enter && !submit;
                if ui.button("Cancelar").clicked() {
                    out = Answer::Cancel;
                }
                if self.goal == Goal::Admin && !self.recovering && self.guard.can_recover() && ui.button("Esqueci a senha").clicked() {
                    self.recovering = true;
                    self.focus = true;
                    self.text.clear();
                    self.error.clear();
                }
                if self.goal == (Goal::Change { exists: true }) && ui.button(RichText::new("Tirar PIN").color(theme::DANGER)).clicked() {
                    out = Answer::Remove;
                }
            });
        });
        if submit {
            out = self.submit();
        } else if matches!(out, Answer::Stay) && modal.should_close() {
            out = Answer::Cancel;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resumos_do_pin_e_da_senha_do_administrador() {
        let s = seal("1234");
        let admin = seal_admin("segredo").unwrap();
        assert!(!admin.contains("segredo"));
        assert!(matches(&s, "1234") && is_admin(&admin, "segredo"));
        assert!(!matches(&s, "1235") && !matches(&s, "") && !is_admin(&admin, "1234"));
        assert!(!matches("estragado", "1234") && !is_admin("estragado", "x") && !is_admin("", ""));
    }
}
