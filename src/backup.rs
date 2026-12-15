//! Backup da configuração: câmeras, visões, PINs e senha do administrador (tudo menos a senha do NVR,
//! que fica no Windows). O arquivo é o próprio config.toml.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

use chrono::{Local, NaiveDate, NaiveDateTime};
use eframe::egui::Context;

use crate::config::Config;
use crate::log;

/// Quantas cópias automáticas ficam guardadas (uma por dia em que houve mudança).
const KEEP: usize = 10;

fn dir(config: &Path) -> PathBuf {
    config.with_file_name("backups")
}

/// Cópias automáticas, da mais antiga para a mais nova (o nome tem a data).
fn copies(config: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir(config)) else { return vec![] };
    let mut v: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "toml")).collect();
    v.sort();
    v
}

/// Antes da primeira mudança do dia, guarda como estava. Falhar aqui não impede de salvar.
pub fn daily(config: &Path) {
    let copy = dir(config).join(format!("{}.toml", chrono::Local::now().format("%Y-%m-%d")));
    // Um arquivo estragado não pode virar cópia.
    if copy.exists() || !config.to_str().is_some_and(|p| Config::load(p).is_ok()) {
        return;
    }
    if std::fs::create_dir_all(dir(config)).is_err() || std::fs::copy(config, &copy).is_err() {
        return;
    }
    let all = copies(config);
    for old in &all[..all.len().saturating_sub(KEEP)] {
        let _ = std::fs::remove_file(old);
    }
}

pub fn newest(config: &Path) -> Option<Config> {
    copies(config).iter().rev().find_map(|p| Config::load(p.to_str()?).ok())
}

/// Pergunta onde salvar. `None` se a pessoa desistiu.
pub fn export(cfg: &Config) -> Option<Result<String, String>> {
    let name = format!("atrio-camera-backup-{}.toml", chrono::Local::now().format("%Y-%m-%d"));
    let path = test_path().or_else(|| dialog().set_file_name(name).save_file())?;
    Some(cfg.write_to(&path).map(|_| format!("Backup salvo em {}", path.display())))
}

/// Pergunta qual arquivo restaurar e já grava como a configuração deste PC.
pub fn import(current: &Config) -> Option<Result<Config, String>> {
    let path = test_path().or_else(|| dialog().pick_file())?;
    Some(read(&path, current).and_then(|cfg| cfg.save().map(|_| cfg)))
}

fn read(path: &Path, current: &Config) -> Result<Config, String> {
    let cfg = path.to_str().and_then(|p| Config::load(p).ok()).filter(|c| !c.host.is_empty() && !c.cameras.is_empty());
    let mut cfg = cfg.ok_or("Este arquivo não é um backup do Atrio-camera, ou está estragado.")?;
    // A senha do NVR não vem no backup: vale a deste PC, se for o mesmo NVR e usuário.
    let same = cfg.host == current.host && cfg.user == current.user;
    cfg.password = if same { current.password.clone() } else { String::new() };
    cfg.backup_dir = current.backup_dir.clone();
    Ok(cfg)
}

fn dialog() -> rfd::FileDialog {
    rfd::FileDialog::new().add_filter("Backup do Atrio-camera", &["toml"])
}

/// Nos testes automáticos não há quem escolha o arquivo.
fn test_path() -> Option<PathBuf> {
    std::env::var_os("BACKUP").filter(|_| cfg!(feature = "roteiro")).map(PathBuf::from)
}

// ───────────── backup diário em outra pasta ─────────────

/// De quanto em quanto tempo confere se o backup de hoje já foi feito.
const CHECK: Duration = Duration::from_secs(600);
const WHEN: &str = "%Y-%m-%d %H:%M";

/// Uma vez por dia, grava o backup na pasta escolhida e apaga o anterior.
pub struct Daily {
    next: Instant,
    rx: Option<Receiver<Result<(), String>>>,
    pub error: Option<String>,
    /// Último backup feito, para avisar se parar de ser feito.
    pub last: Option<NaiveDateTime>,
    dismissed: Option<NaiveDate>,
}

/// Ao lado da configuração, e não dentro dela: muda todo dia.
fn last_path() -> PathBuf {
    Config::app_path().with_file_name("ultimo-backup.txt")
}

impl Daily {
    pub fn new() -> Self {
        let last = std::fs::read_to_string(last_path()).ok().and_then(|t| NaiveDateTime::parse_from_str(t.trim(), WHEN).ok());
        Daily { next: Instant::now(), rx: None, error: None, last, dismissed: None }
    }

    /// A pasta mudou: faz agora e esquece o que houve com a anterior.
    pub fn restart(&mut self) {
        let _ = std::fs::remove_file(last_path());
        *self = Daily::new();
    }

    pub fn tick(&mut self, ctx: &Context, cfg: &Config) {
        if let Some(res) = self.rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.rx = None;
            match res {
                Ok(()) => {
                    self.error = None;
                    self.last = Some(Local::now().naive_local());
                    let _ = std::fs::write(last_path(), Local::now().format(WHEN).to_string());
                }
                Err(e) => {
                    if self.error.as_ref() != Some(&e) {
                        log::write(&format!("backup diário: {e}"));
                    }
                    self.error = Some(e);
                }
            }
        }
        let Some(dir) = cfg.backup_dir.clone() else { return };
        let done = self.last.is_some_and(|l| l.date() == Local::now().date_naive());
        if done || self.rx.is_some() || Instant::now() < self.next || cfg.cameras.is_empty() {
            return;
        }
        self.next = Instant::now() + CHECK;
        // Pasta de rede pode demorar a responder: fora da interface.
        let (tx, rx) = channel();
        let (cfg, ctx) = (cfg.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(daily_copy(Path::new(&dir), &pc_name(), &cfg, Local::now().date_naive()));
            ctx.request_repaint();
        });
        self.rx = Some(rx);
    }

    /// Aviso para quem usa o programa quando o backup está há mais de um dia e meio sem ser feito.
    pub fn alert(&self, cfg: &Config) -> Option<String> {
        let error = self.error.as_ref().filter(|_| cfg.backup_dir.is_some())?;
        let now = Local::now().naive_local();
        if self.dismissed == Some(now.date()) || self.last.is_some_and(|l| now - l < chrono::Duration::hours(36)) {
            return None;
        }
        let since = self.last.map(|l| format!(" desde {}", l.format("%d/%m"))).unwrap_or_default();
        Some(format!("O backup diário não está sendo feito{since}. {error}"))
    }

    /// Volta a avisar amanhã.
    pub fn dismiss(&mut self) {
        self.dismissed = Some(Local::now().date_naive());
    }
}

/// Vários PCs podem usar a mesma pasta: cada um só mexe nos próprios arquivos.
fn pc_name() -> String {
    let n: String = std::env::var("COMPUTERNAME").unwrap_or_default().chars().filter(|c| c.is_alphanumeric() || *c == '-').collect();
    if n.is_empty() { "PC".into() } else { n }
}

fn daily_copy(dir: &Path, pc: &str, cfg: &Config, today: NaiveDate) -> Result<(), String> {
    if !dir.is_dir() {
        return Err(format!("Não consegui abrir a pasta {}.", dir.display()));
    }
    let prefix = format!("atrio-camera-{pc}-");
    let file = dir.join(format!("{prefix}{}.toml", today.format("%Y-%m-%d")));
    cfg.write_to(&file)?;
    // Só apaga o anterior depois de conferir que o novo abre.
    let saved = file.to_str().and_then(|p| Config::load(p).ok());
    if !saved.is_some_and(|c| c.cameras.len() == cfg.cameras.len() && c.views == cfg.views) {
        return Err(format!("O arquivo {} não ficou bom.", file.display()));
    }
    for old in std::fs::read_dir(dir).map_err(|e| e.to_string())?.flatten().map(|e| e.path()).filter(|p| *p != file) {
        let name = old.file_name().unwrap_or_default().to_string_lossy().to_string();
        let date = name.strip_prefix(&prefix).and_then(|n| n.strip_suffix(".toml"));
        if date.is_some_and(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").is_ok()) {
            std::fs::remove_file(&old).map_err(|e| format!("Não consegui apagar o backup anterior: {e}"))?;
        }
    }
    Ok(())
}

pub fn pick_dir() -> Option<String> {
    let dir = test_path().or_else(|| rfd::FileDialog::new().pick_folder())?;
    dir.to_str().map(String::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::CameraCfg;
    use crate::layout::ViewCfg;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("atrio-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn sample() -> Config {
        let mut c = Config::empty();
        (c.host, c.user, c.password) = ("nvr".into(), "u".into(), "senha-nvr".into());
        c.admin = Some("a:b".into());
        c.cameras.push(CameraCfg::new("Portão".into(), 1));
        let mut v = ViewCfg::new("João".into());
        v.pin = Some("c:d".into());
        v.add("#1");
        c.views.push(v);
        c
    }

    #[test]
    fn backup_traz_de_volta_pins_e_senha_do_administrador() {
        let d = temp("ida-e-volta");
        let (file, cfg) = (d.join("b.toml"), sample());
        cfg.write_to(&file).unwrap();
        assert!(!std::fs::read_to_string(&file).unwrap().contains("senha-nvr"));
        let back = read(&file, &cfg).unwrap();
        assert_eq!((&back.admin, &back.views, &back.password), (&cfg.admin, &cfg.views, &cfg.password));
        // Em outro PC, falta só a senha do NVR.
        let other = read(&file, &Config::empty()).unwrap();
        assert_eq!((&other.admin, other.password.as_str()), (&cfg.admin, ""));
        std::fs::write(&file, "qualquer coisa").unwrap();
        assert!(read(&file, &cfg).is_err());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn copias_automaticas() {
        let d = temp("copias");
        let config = d.join("config.toml");
        daily(&config);
        assert!(copies(&config).is_empty(), "sem configuração, nada a copiar");
        sample().write_to(&config).unwrap();
        std::fs::create_dir_all(dir(&config)).unwrap();
        for i in 10..22 {
            std::fs::copy(&config, dir(&config).join(format!("2020-01-{i}.toml"))).unwrap();
        }
        daily(&config);
        assert_eq!(copies(&config).len(), KEEP);
        std::fs::write(&config, "estragado").unwrap();
        assert_eq!(newest(&config).unwrap().views, sample().views);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn backup_diario_troca_so_o_anterior_deste_pc() {
        let d = temp("diario");
        let day = |n| NaiveDate::from_ymd_opt(2026, 1, n).unwrap();
        for other in ["atrio-camera-PORTARIA2-2026-01-01.toml", "atrio-camera-PORTARIA-notas.toml", "foto.png"] {
            std::fs::write(d.join(other), "x").unwrap();
        }
        daily_copy(&d, "PORTARIA", &sample(), day(1)).unwrap();
        daily_copy(&d, "PORTARIA", &sample(), day(2)).unwrap();
        let mut names: Vec<_> = std::fs::read_dir(&d).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        let expected = ["atrio-camera-PORTARIA-2026-01-02.toml", "atrio-camera-PORTARIA-notas.toml", "atrio-camera-PORTARIA2-2026-01-01.toml", "foto.png"];
        assert_eq!(names, expected);
        assert!(daily_copy(&d.join("nao-existe"), "PORTARIA", &sample(), day(3)).is_err());
        let _ = std::fs::remove_dir_all(d);
    }
}
