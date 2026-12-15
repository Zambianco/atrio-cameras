//! Backup da configuração: câmeras, visões, PINs e senha do administrador (tudo menos a senha do NVR,
//! que fica no Windows). O arquivo é o próprio config.toml.

use std::path::{Path, PathBuf};

use crate::config::Config;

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
    Ok(cfg)
}

fn dialog() -> rfd::FileDialog {
    rfd::FileDialog::new().add_filter("Backup do Atrio-camera", &["toml"])
}

/// Nos testes automáticos não há quem escolha o arquivo.
fn test_path() -> Option<PathBuf> {
    std::env::var_os("BACKUP").filter(|_| cfg!(feature = "roteiro")).map(PathBuf::from)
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
}
