//! Registro do que deu errado (%LOCALAPPDATA%\Cameras\registro.txt), para investigar depois.

use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;

/// Ao passar deste tamanho, vira "registro-anterior.txt" e começa outro.
const MAX: u64 = 1_000_000;

/// Pasta do que é só deste PC e pode ser refeito.
pub fn dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("Cameras")
}

pub fn path() -> PathBuf {
    dir().join("registro.txt")
}

/// Nunca falha nem atrapalha o programa: sem disco, só não registra.
pub fn write(text: &str) {
    static LOCK: Mutex<()> = Mutex::new(());
    let text = hide_passwords(text);
    eprintln!("{text}");
    if cfg!(test) {
        return;
    }
    let _guard = LOCK.lock();
    let file = path();
    let _ = std::fs::create_dir_all(dir());
    if std::fs::metadata(&file).is_ok_and(|m| m.len() > MAX) {
        let _ = std::fs::rename(&file, dir().join("registro-anterior.txt"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&file) {
        let _ = writeln!(f, "{}  {}", chrono::Local::now().format("%d/%m/%Y %H:%M:%S"), text.replace('\n', " "));
    }
}

/// Um programa que fecha sozinho deixa escrito por quê.
pub fn catch_panics() {
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        write(&format!("falha grave: {info}"));
        before(info);
    }));
}

/// "rtsp://usuario:senha@nvr" vira "rtsp://***@nvr".
fn hide_passwords(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(i) = rest.find("://") {
        let (head, tail) = rest.split_at(i + 3);
        out.push_str(head);
        let end = tail.find(|c: char| c == '/' || c.is_whitespace()).unwrap_or(tail.len());
        rest = match tail[..end].rfind('@') {
            Some(at) => {
                out.push_str("***");
                &tail[at..]
            }
            None => tail,
        };
    }
    out + rest
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn senha_nao_vai_para_o_registro() {
        assert_eq!(hide_passwords("erro em rtsp://u:s%40x@10.0.0.1:554/a e http://b/c@d"), "erro em rtsp://***@10.0.0.1:554/a e http://b/c@d");
        assert_eq!(hide_passwords("sem endereço"), "sem endereço");
    }
}
