//! Limite de tentativas de PIN e de senha do administrador, e a recuperação da senha pelo celular.
//!
//! Três erros seguidos: espera de 30 s, que dobra a cada novo erro. Com dez, o PIN deixa de valer e só
//! a senha do administrador abre. A senha do administrador, com dez, só é liberada pelo código do
//! celular (se a recuperação estiver ativada), que também serve para quem a esqueceu. Ver câmeras e
//! gravações nunca é bloqueado.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use ring::hmac;
use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::{log, pin};

const FREE: u32 = 3;
pub const LOCK: u32 = 10;
const FIRST_WAIT: u64 = 30;
const MAX_WAIT: u64 = 3600;
const ADMIN: &str = "admin";
const CODE: &str = "codigo";

#[derive(Clone, Copy, Default, Debug, PartialEq, Serialize, Deserialize)]
pub struct Attempts {
    errors: u32,
    /// Quando pode tentar de novo (segundos desde 1970).
    until: u64,
}

impl Attempts {
    pub fn wait(&self, now: u64) -> u64 {
        // Se o relógio do Windows voltou no tempo, a espera não passa do máximo.
        self.until.saturating_sub(now).min(MAX_WAIT)
    }

    pub fn locked(&self) -> bool {
        self.errors >= LOCK
    }

    fn fail(&mut self, now: u64) {
        self.errors = (self.errors + 1).min(LOCK);
        if self.errors >= FREE {
            self.until = now + (FIRST_WAIT << (self.errors - FREE)).min(MAX_WAIT);
        }
    }
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// "0:30"
pub fn clock(secs: u64) -> String {
    format!("{}:{:02}", secs / 60, secs % 60)
}

/// Os erros ficam em arquivo: fechar e abrir o programa não zera a espera.
pub struct Guard {
    path: PathBuf,
    /// Segredo do código do celular, se a recuperação estiver ativada.
    secret: Option<Vec<u8>>,
}

impl Guard {
    pub fn here() -> Guard {
        Guard { path: Config::app_path().with_file_name("tentativas.toml"), secret: Config::load_2fa().and_then(|s| from_base32(&s)) }
    }

    fn all(&self) -> BTreeMap<String, Attempts> {
        std::fs::read_to_string(&self.path).ok().and_then(|t| toml::from_str(&t).ok()).unwrap_or_default()
    }

    fn change(&self, key: &str, f: impl FnOnce(&mut Attempts)) {
        let mut all = self.all();
        let old = all.remove(key);
        let mut a = old.unwrap_or_default();
        f(&mut a);
        if a.errors > 0 {
            all.insert(key.into(), a);
        } else if old.is_none() {
            return;
        }
        let text = toml::to_string(&all).map_err(|e| e.to_string());
        if let Err(e) = text.and_then(|t| std::fs::write(&self.path, t).map_err(|e| e.to_string())) {
            log::write(&format!("não consegui guardar as tentativas de senha: {e}"));
        }
    }

    pub fn admin(&self) -> Attempts {
        self.all().get(ADMIN).copied().unwrap_or_default()
    }

    pub fn pin(&self, sealed: &str) -> Attempts {
        self.all().get(pin_key(sealed)).copied().unwrap_or_default()
    }

    pub fn code(&self) -> Attempts {
        self.all().get(CODE).copied().unwrap_or_default()
    }

    /// A senha do administrador pode ser recuperada pelo celular.
    pub fn can_recover(&self) -> bool {
        self.secret.is_some()
    }

    /// Abre uma visão com o PIN dela ou com a senha do administrador. Erro vazio = está esperando ou
    /// bloqueado, o que a tela já explica.
    pub fn try_pin(&self, sealed: &str, admin: Option<&str>, typed: &str, now: u64) -> Result<(), String> {
        let key = pin_key(sealed);
        // A senha do administrador tem pelo menos 6 letras: quatro números só podem ser um PIN.
        if typed.len() == pin::DIGITS && typed.bytes().all(|b| b.is_ascii_digit()) {
            let a = self.pin(sealed);
            if a.wait(now) > 0 || (a.locked() && admin.is_some()) {
                return Err(String::new());
            }
            if pin::matches(sealed, typed) {
                self.change(key, |a| *a = Attempts::default());
                return Ok(());
            }
            self.change(key, |a| a.fail(now));
            log::write(&format!("PIN errado ({}º erro seguido)", self.pin(sealed).errors));
            return Err("PIN errado.".into());
        }
        let Some(admin) = admin else { return Err("O PIN tem 4 números.".into()) };
        self.try_admin(admin, typed, now)?;
        self.change(key, |a| *a = Attempts::default());
        Ok(())
    }

    pub fn try_admin(&self, sealed: &str, typed: &str, now: u64) -> Result<(), String> {
        let a = self.admin();
        if a.wait(now) > 0 || (a.locked() && self.can_recover()) {
            return Err(String::new());
        }
        if pin::is_admin(sealed, typed) {
            self.change(ADMIN, |a| *a = Attempts::default());
            return Ok(());
        }
        self.change(ADMIN, |a| a.fail(now));
        log::write(&format!("senha do administrador errada ({}º erro seguido)", self.admin().errors));
        Err("Senha do administrador errada.".into())
    }

    /// Recupera o acesso do administrador com o código do celular.
    pub fn try_code(&self, code: &str, now: u64) -> Result<(), String> {
        let Some(secret) = &self.secret else { return Err("A recuperação pelo celular não está ativada.".into()) };
        if self.code().wait(now) > 0 {
            return Err(String::new());
        }
        if code_is_valid(secret, code, now) {
            self.change(CODE, |a| *a = Attempts::default());
            self.change(ADMIN, |a| *a = Attempts::default());
            log::write("acesso do administrador recuperado pelo celular");
            return Ok(());
        }
        self.change(CODE, |a| a.fail(now));
        log::write(&format!("código do celular errado ({}º erro seguido)", self.code().errors));
        Err("Código errado.".into())
    }
}

/// Só o "sal" do PIN: identifica a trava sem repetir o resumo. Um PIN novo começa do zero.
fn pin_key(sealed: &str) -> &str {
    sealed.split(':').next().unwrap_or(sealed)
}

// ───────────── código do celular (TOTP, RFC 6238) ─────────────

const BASE32: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

pub fn new_secret() -> Result<String, String> {
    let mut b = [0u8; 20];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut b)
        .map_err(|_| "O Windows não gerou um número aleatório.".to_string())?;
    Ok(to_base32(&b))
}

/// Endereço que vai no QR code. Serve para Google Authenticator, Microsoft Authenticator e outros.
pub fn qr_text(secret: &str) -> String {
    let pc = std::env::var("COMPUTERNAME").unwrap_or_default();
    let pc: String = pc.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').collect();
    format!("otpauth://totp/Atrio-camera:{pc}?secret={secret}&issuer=Atrio-camera")
}

pub fn check_code(secret: &str, code: &str) -> bool {
    from_base32(secret).is_some_and(|s| code_is_valid(&s, code, now()))
}

/// Aceita também o código anterior e o seguinte: os relógios nunca estão iguais.
fn code_is_valid(secret: &[u8], code: &str, now: u64) -> bool {
    let typed: String = code.chars().filter(|c| !c.is_whitespace()).collect();
    let step = now / 30;
    (step.saturating_sub(1)..=step + 1).any(|s| totp(secret, s) == typed)
}

fn totp(secret: &[u8], step: u64) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, secret);
    let tag = hmac::sign(&key, &step.to_be_bytes());
    let h = tag.as_ref();
    let at = (h[19] & 15) as usize;
    let n = u32::from_be_bytes([h[at], h[at + 1], h[at + 2], h[at + 3]]) & 0x7fff_ffff;
    format!("{:06}", n % 1_000_000)
}

fn to_base32(b: &[u8]) -> String {
    let (mut out, mut acc, mut bits) = (String::new(), 0u32, 0);
    for &x in b {
        acc = ((acc << 8) | x as u32) & 0xffff;
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(BASE32[((acc >> bits) & 31) as usize] as char);
        }
    }
    out
}

fn from_base32(s: &str) -> Option<Vec<u8>> {
    let (mut out, mut acc, mut bits) = (vec![], 0u32, 0);
    for c in s.bytes() {
        acc = ((acc << 5) | BASE32.iter().position(|b| *b == c)? as u32) & 0xffff;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guard(name: &str, secret: Option<Vec<u8>>) -> Guard {
        let path = std::env::temp_dir().join(format!("atrio-tentativas-{name}-{}.toml", std::process::id()));
        let _ = std::fs::remove_file(&path);
        Guard { path, secret }
    }

    #[test]
    fn codigos_da_rfc_6238() {
        let s = b"12345678901234567890";
        for (t, code) in [(59, "287082"), (1111111109, "081804"), (1234567890, "005924"), (20000000000, "353130")] {
            assert_eq!(totp(s, t / 30), code);
            assert!(code_is_valid(s, code, t) && code_is_valid(s, code, t + 30) && !code_is_valid(s, code, t + 90));
        }
        assert_eq!(to_base32(s), "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ");
        assert_eq!(from_base32(&new_secret().unwrap()).unwrap().len(), 20);
    }

    #[test]
    fn pin_espera_dobra_e_bloqueia() {
        let g = guard("pin", None);
        let (sealed, admin) = (pin::seal("1234"), pin::seal_admin("segredo").unwrap());
        let admin = Some(admin.as_str());
        let mut now = 1_000_000;
        let mut waits = vec![];
        for _ in 0..LOCK {
            assert!(g.try_pin(&sealed, admin, "0000", now).is_err());
            let w = g.pin(&sealed).wait(now);
            if w > 0 {
                // Durante a espera, nem o PIN certo entra, e insistir não conta como erro.
                let before = g.pin(&sealed);
                assert!(g.try_pin(&sealed, admin, "1234", now + w - 1).is_err());
                assert_eq!(g.pin(&sealed), before);
            }
            waits.push(w);
            now += w;
        }
        assert_eq!(waits, [0, 0, 30, 60, 120, 240, 480, 960, 1920, 3600]);
        assert!(g.pin(&sealed).locked() && g.try_pin(&sealed, admin, "1234", now).is_err());
        assert!(g.try_pin(&sealed, admin, "segredo", now).is_ok());
        assert!(g.try_pin(&sealed, admin, "1234", now).is_ok(), "o administrador libera o PIN de novo");
        let _ = std::fs::remove_file(&g.path);
    }

    #[test]
    fn celular_recupera_o_administrador() {
        let secret = b"12345678901234567890".to_vec();
        let g = guard("admin", Some(secret.clone()));
        let admin = pin::seal_admin("segredo").unwrap();
        let mut now = 1_000_000;
        assert!(g.try_admin(&admin, "segredo", now).is_ok(), "no dia a dia, só a senha basta");
        for _ in 0..LOCK {
            assert!(g.try_admin(&admin, "errada", now).is_err());
            now += g.admin().wait(now);
        }
        assert!(g.try_admin(&admin, "segredo", now).is_err(), "bloqueada depois de dez erros");
        for _ in 0..FREE {
            assert!(g.try_code("000000", now).is_err());
        }
        assert!(g.try_code(&totp(&secret, now / 30), now).is_err(), "o código também tem limite de tentativas");
        now += g.code().wait(now);
        assert!(g.try_code(&totp(&secret, now / 30), now).is_ok());
        assert!(g.try_admin(&admin, "segredo", now).is_ok());
        let _ = std::fs::remove_file(&g.path);
    }

    #[test]
    fn sem_celular_o_administrador_so_espera() {
        let g = guard("admin-sem-celular", None);
        let admin = pin::seal_admin("segredo").unwrap();
        let mut now = 1_000_000;
        for _ in 0..LOCK + 2 {
            assert!(g.try_admin(&admin, "errada", now).is_err());
            now += g.admin().wait(now);
        }
        assert!(g.try_code("000000", now).is_err());
        assert!(g.try_admin(&admin, "segredo", now).is_ok());
        let _ = std::fs::remove_file(&g.path);
    }
}
