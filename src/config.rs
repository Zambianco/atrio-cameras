use crate::layout::ViewCfg;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::backup;

#[derive(Deserialize, Serialize, Clone)]
pub struct Config {
    #[serde(default)]
    pub host: String,
    #[serde(default = "d_port")]
    pub port: u16,
    #[serde(default)]
    pub user: String,
    #[serde(default, skip_serializing)]
    pub password: String,
    /// Câmeras por tela (0 = todas).
    #[serde(default)]
    pub per_page: usize,
    /// Última visão aberta (0 = "Todas"; 1 = primeira visão criada...).
    #[serde(default)]
    pub view: usize,
    /// Senha do administrador, que abre qualquer visão travada (ver pin.rs). Só o resumo dela.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admin: Option<String>,
    /// Pasta do backup diário (ver backup.rs). É deste PC: não é trazida por um backup restaurado.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_dir: Option<String>,
    #[serde(default, rename = "camera")]
    pub cameras: Vec<CameraCfg>,
    #[serde(default, rename = "view_layout")]
    pub views: Vec<ViewCfg>,
}

#[derive(Deserialize, Serialize, Clone)]
pub struct CameraCfg {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url_sub: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url_main: Option<String>,
}

fn d_port() -> u16 {
    554
}
impl CameraCfg {
    pub fn new(name: String, channel: u32) -> Self {
        CameraCfg {
            name,
            host: None,
            port: None,
            user: None,
            password: None,
            channel: Some(channel),
            url_sub: None,
            url_main: None,
        }
    }

    /// Identificador estável, usado pelas visões (não muda se a câmera for renomeada).
    pub fn key(&self) -> String {
        match (&self.url_sub, &self.host) {
            (Some(_), _) => self.name.clone(),
            (None, host) => format!("{}#{}", host.as_deref().unwrap_or(""), self.channel.unwrap_or(1)),
        }
    }
}

pub struct Camera {
    pub key: String,
    pub name: String,
    pub url_sub: String,
    pub url_main: String,
    /// Base da URL de gravação (falta acrescentar ?starttime=...&endtime=...).
    pub playback_base: String,
    /// Acesso à API de gravações.
    pub target: crate::isapi::Target,
}

const KEYRING_SERVICE: &str = "CamerasHikvision";
const KEYRING_USER: &str = "nvr";
/// Segredo do código do celular. Fica fora do config.toml para não ir junto nos backups.
const KEYRING_2FA: &str = "admin2fa";

impl Config {
    pub fn empty() -> Config {
        Config {
            host: String::new(),
            port: d_port(),
            user: String::new(),
            password: String::new(),
            per_page: 0,
            view: 0,
            admin: None,
            backup_dir: None,
            cameras: Vec::new(),
            views: Vec::new(),
        }
    }

    /// Pasta de configuração do app: %APPDATA%\Cameras
    pub fn app_path() -> PathBuf {
        if let Some(p) = std::env::var_os("CAMERAS_CONFIG") {
            return PathBuf::from(p);
        }
        let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
        base.join("Cameras").join("config.toml")
    }

    /// Salva tudo menos a senha (que vai para o Gerenciador de Credenciais).
    pub fn save(&self) -> Result<(), String> {
        let path = Self::app_path();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        backup::daily(&path);
        self.write_to(&path)
    }

    /// Escreve ao lado e só depois troca: se a luz cair no meio, o arquivo antigo continua inteiro.
    pub fn write_to(&self, path: &Path) -> Result<(), String> {
        use std::io::Write;
        let text = toml::to_string_pretty(self).map_err(|e| e.to_string())?;
        let mut tmp = path.as_os_str().to_owned();
        tmp.push(".tmp");
        let write = || {
            let mut f = std::fs::File::create(&tmp)?;
            f.write_all(text.as_bytes())?;
            f.sync_all()?;
            drop(f);
            std::fs::rename(&tmp, path)
        };
        write().map_err(|e| format!("Não consegui gravar {}: {e}", path.display()))
    }

    /// Configuração deste PC. Se o arquivo estiver estragado, usa a cópia automática mais nova.
    fn load_app() -> Option<Config> {
        let path = Self::app_path();
        match Config::load(path.to_str()?) {
            Ok(cfg) => Some(cfg),
            Err(_) if path.exists() => backup::newest(&path),
            Err(_) => None,
        }
    }

    pub fn save_password(pass: &str) -> Result<(), String> {
        keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER)
            .and_then(|e| e.set_password(pass))
            .map_err(|e| format!("Não consegui guardar a senha no Windows: {e}"))
    }

    pub fn load_password() -> Option<String> {
        // Para testar a primeira abertura num PC sem a senha salva.
        if cfg!(feature = "roteiro") && std::env::var_os("SEM_SENHA").is_some() {
            return None;
        }
        keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER).ok()?.get_password().ok()
    }

    pub fn load_2fa() -> Option<String> {
        if cfg!(feature = "roteiro") {
            return std::env::var("SEGREDO_2FA").ok();
        }
        keyring::Entry::new(KEYRING_SERVICE, KEYRING_2FA).ok()?.get_password().ok()
    }

    /// `None` desativa.
    pub fn save_2fa(secret: Option<&str>) -> Result<(), String> {
        if cfg!(feature = "roteiro") {
            return Ok(());
        }
        let entry = keyring::Entry::new(KEYRING_SERVICE, KEYRING_2FA).map_err(|e| e.to_string())?;
        match secret {
            Some(s) => entry.set_password(s),
            None => entry.delete_credential(),
        }
        .map_err(|e| format!("O Windows não guardou a mudança: {e}"))
    }

    /// Configuração salva pelo app (com a senha lida do Windows).
    pub fn load_saved() -> Option<Config> {
        let mut cfg = Self::load_app()?;
        cfg.password = Self::load_password()?;
        if cfg.host.is_empty() || cfg.cameras.is_empty() {
            return None;
        }
        Some(cfg)
    }

    /// Configuração deste PC que só precisa da senha do NVR.
    pub fn load_without_password() -> Option<Config> {
        Self::load_app().filter(|c| !c.host.is_empty() && !c.cameras.is_empty())
    }

    pub fn load(path: &str) -> Result<Config, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("Não consegui ler {path}: {e}"))?;
        toml::from_str(&text).map_err(|e| format!("Erro em {path}: {e}"))
    }

    pub fn cameras(&self) -> Vec<Camera> {
        self.cameras
            .iter()
            .map(|c| {
                let host = c.host.clone().unwrap_or_else(|| self.host.clone());
                let port = c.port.unwrap_or(self.port);
                let user = c.user.clone().unwrap_or_else(|| self.user.clone());
                let pass = c.password.clone().unwrap_or_else(|| self.password.clone());
                let ch = c.channel.unwrap_or(1);
                // Hikvision: canal N -> N01 = principal, N02 = substream
                let build = |suffix: u32| {
                    format!(
                        "rtsp://{}:{}@{}:{}/Streaming/Channels/{}0{}",
                        enc(&user),
                        enc(&pass),
                        host,
                        port,
                        ch,
                        suffix
                    )
                };
                Camera {
                    key: c.key(),
                    name: c.name.clone(),
                    target: crate::isapi::Target {
                        host: host.clone(),
                        user: user.clone(),
                        pass: pass.clone(),
                        channel: ch,
                    },
                    playback_base: format!(
                        "rtsp://{}:{}@{}:{}/Streaming/tracks/{}01",
                        enc(&user),
                        enc(&pass),
                        host,
                        port,
                        ch
                    ),
                    url_sub: c.url_sub.clone().unwrap_or_else(|| build(2)),
                    url_main: c.url_main.clone().unwrap_or_else(|| build(1)),
                }
            })
            .collect()
    }
}

/// Codifica usuário/senha para uso dentro da URL (ex.: "@" vira "%40").
fn enc(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}
