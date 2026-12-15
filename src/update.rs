//! Atualização automática: uma vez por dia pergunta ao GitHub se há uma versão (Release) mais nova e, se
//! o usuário aceitar, baixa o zip, confere a assinatura, fecha o programa, troca os arquivos e abre de novo.
//!
//! Para publicar uma versão: aumente `version` no Cargo.toml, rode empacotar.ps1 e crie no GitHub uma
//! Release com a tag `v<versão>` anexando pacote\Cameras.zip e pacote\Cameras.zip.sig (usados aqui) e
//! pacote\Instalar-Atrio-camera.exe. Sem o .sig, a versão não é oferecida.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};

use eframe::egui::{self, RichText};

use crate::{log, signature, theme};

/// "dono/repositório" no GitHub.
const REPO: &str = "Zambianco/atrio-cameras";
const DAY: Duration = Duration::from_secs(24 * 3600);
/// Sem internet: tenta de novo mais cedo.
const RETRY: Duration = Duration::from_secs(3600);

#[derive(Clone)]
pub struct Release {
    version: String,
    zip: String,
    sig: String,
}

enum Msg {
    Checked(Result<Option<Release>, String>),
    Ready,
    Failed(String),
}

pub struct Updater {
    release: Option<Release>,
    busy: bool,
    error: Option<String>,
    dismissed: bool,
    next_check: Instant,
    /// Como terminou a atualização que reabriu o programa.
    result: Option<Result<String, String>>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

impl Updater {
    pub fn new() -> Self {
        let (tx, rx) = channel();
        let result = if cfg!(feature = "roteiro") { None } else { finished(&log::dir()) };
        if let Some(Err(e)) = &result {
            log::write(&format!("a atualização falhou: {e}"));
        }
        Updater { release: None, busy: false, error: None, dismissed: false, next_check: Instant::now(), result, tx, rx }
    }

    fn check(&mut self, ctx: &egui::Context) {
        if cfg!(feature = "roteiro") || self.busy || Instant::now() < self.next_check {
            return;
        }
        self.next_check = Instant::now() + DAY;
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Checked(check()));
            ctx.request_repaint();
        });
    }

    fn install(&mut self, ctx: &egui::Context, release: Release) {
        self.busy = true;
        self.error = None;
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let msg = match download_and_launch(&release) {
                Ok(()) => Msg::Ready,
                Err(e) => Msg::Failed(e),
            };
            let _ = tx.send(msg);
            ctx.request_repaint();
        });
    }

    /// Mostra o aviso na parte de baixo da janela, quando há versão nova.
    pub fn ui(&mut self, ctx: &egui::Context) {
        self.check(ctx);
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Checked(Ok(r)) => {
                    // Quem clicou em "Depois" é lembrado no dia seguinte.
                    self.dismissed = false;
                    self.release = r;
                }
                Msg::Checked(Err(e)) => {
                    log::write(&format!("não consegui procurar atualizações: {e}"));
                    self.next_check = Instant::now() + RETRY;
                }
                Msg::Ready => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                Msg::Failed(e) => {
                    log::write(&format!("a atualização falhou: {e}"));
                    self.busy = false;
                    self.error = Some(e);
                }
            }
        }
        if let Some(r) = &self.result {
            let mut close = false;
            egui::TopBottomPanel::bottom("updated_bar").frame(theme::bar()).show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    match r {
                        Ok(v) => ui.label(format!("Programa atualizado para a versão {v}.")),
                        Err(e) => ui.colored_label(theme::DANGER, format!("A atualização não foi instalada, e o programa continua na versão {}. {e}", env!("CARGO_PKG_VERSION"))),
                    };
                    close = ui.button("Fechar").clicked();
                });
            });
            if close {
                self.result = None;
            }
        }
        let Some(release) = self.release.clone() else { return };
        if self.dismissed && !self.busy {
            return;
        }
        let mut install = false;
        egui::TopBottomPanel::bottom("update_bar").frame(theme::bar()).show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                if self.busy {
                    ui.spinner();
                    ui.label("Baixando a atualização… o programa vai reabrir sozinho.");
                    return;
                }
                ui.label(format!("Nova versão disponível: {}", release.version));
                if let Some(e) = &self.error {
                    ui.label(RichText::new(format!("Falhou: {e}")).color(theme::DANGER));
                }
                install = theme::primary(ui, "Atualizar agora").clicked();
                self.dismissed = ui.button("Depois").clicked();
            });
        });
        if install {
            self.install(ctx, release);
        }
    }
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(60))
        .user_agent("cameras-updater")
        .build()
}

fn parse_version(s: &str) -> Vec<u32> {
    s.trim().trim_start_matches(['v', 'V']).split('.').map(|p| p.parse().unwrap_or(0)).collect()
}

fn is_newer(tag: &str) -> bool {
    parse_version(tag) > parse_version(env!("CARGO_PKG_VERSION"))
}

fn check() -> Result<Option<Release>, String> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let text = agent().get(&url).set("Accept", "application/vnd.github+json").call().map_err(|e| e.to_string())?
        .into_string().map_err(|e| e.to_string())?;
    let json: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let tag = json["tag_name"].as_str().ok_or("sem tag_name")?;
    if !is_newer(tag) {
        return Ok(None);
    }
    let asset = |name: &str| {
        let a = json["assets"].as_array()?.iter().find(|a| a["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(name)))?;
        a["browser_download_url"].as_str().map(String::from)
    };
    let zip = asset("Cameras.zip").ok_or(format!("a versão {tag} não tem o Cameras.zip"))?;
    let sig = asset("Cameras.zip.sig").ok_or(format!("a versão {tag} não está assinada"))?;
    Ok(Some(Release { version: tag.to_string(), zip, sig }))
}

fn download(url: &str) -> Result<Vec<u8>, String> {
    if !url.starts_with("https://github.com/") {
        return Err("endereço de download inesperado".into());
    }
    let resp = agent().get(url).call().map_err(|e| e.to_string())?;
    let expected: Option<usize> = resp.header("Content-Length").and_then(|v| v.parse().ok());
    let mut data = vec![];
    resp.into_reader().take(1 << 29).read_to_end(&mut data).map_err(|e| e.to_string())?;
    if expected.is_some_and(|n| n != data.len()) || data.is_empty() {
        return Err("download incompleto".into());
    }
    Ok(data)
}

/// Baixa o zip e deixa um script esperando este programa fechar para copiar os arquivos e reabrir.
fn download_and_launch(r: &Release) -> Result<(), String> {
    let sig = String::from_utf8(download(&r.sig)?).map_err(|_| "assinatura estragada")?;
    let data = download(&r.zip)?;
    if !signature::verify(signature::PUBLIC_KEY, &r.version, &data, &sig) {
        return Err("a assinatura do arquivo baixado não confere, então ele não foi instalado".into());
    }
    let dir = std::env::temp_dir().join("cameras-update");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let zip = dir.join("Cameras.zip");
    std::fs::write(&zip, data).map_err(|e| e.to_string())?;

    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dest = exe.parent().ok_or("pasta do programa não encontrada")?;
    let script = dir.join("atualizar.ps1");
    std::fs::write(&script, SCRIPT).map_err(|e| e.to_string())?;
    let state = log::dir();
    std::fs::create_dir_all(&state).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(error_file(&state));
    std::fs::write(target_file(&state), &r.version).map_err(|e| e.to_string())?;

    use std::os::windows::process::CommandExt;
    std::process::Command::new("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-WindowStyle", "Hidden", "-File"])
        .arg(&script)
        .arg(std::process::id().to_string())
        .arg(&zip)
        .arg(dest)
        .arg(error_file(&state))
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Versão que estava sendo instalada quando o programa fechou.
fn target_file(dir: &Path) -> PathBuf {
    dir.join("atualizacao.txt")
}

fn error_file(dir: &Path) -> PathBuf {
    dir.join("atualizacao-erro.txt")
}

/// Na abertura: se havia uma atualização em andamento, diz se deu certo.
fn finished(dir: &Path) -> Option<Result<String, String>> {
    let target = std::fs::read_to_string(target_file(dir)).ok()?;
    let _ = std::fs::remove_file(target_file(dir));
    let error = std::fs::read_to_string(error_file(dir)).unwrap_or_default();
    let _ = std::fs::remove_file(error_file(dir));
    if !is_newer(&target) {
        return Some(Ok(env!("CARGO_PKG_VERSION").into()));
    }
    Some(Err(error.trim_start_matches('\u{feff}').split_whitespace().collect::<Vec<_>>().join(" ")))
}

/// Guarda os arquivos atuais antes de trocar: se a cópia falhar no meio, volta tudo como estava.
const SCRIPT: &str = r#"param($ProcId, $Zip, $Dest, $ErrFile)
$ErrorActionPreference = 'Stop'
$work = Split-Path $Zip
function Copy-Tree($From, $To) {
    robocopy $From $To /E /R:10 /W:1 | Out-Null
    if ($LASTEXITCODE -ge 8) { throw "Nao consegui copiar os arquivos (robocopy $LASTEXITCODE)." }
}
try {
    Wait-Process -Id $ProcId -Timeout 60 -ErrorAction SilentlyContinue
    $tmp = Join-Path $work 'novo'
    $old = Join-Path $work 'anterior'
    Expand-Archive -Path $Zip -DestinationPath $tmp -Force
    $src = Join-Path $tmp 'Cameras'
    if (-not (Test-Path (Join-Path $src 'cameras.exe'))) { throw 'O arquivo baixado nao tem o programa.' }
    Copy-Tree $Dest $old
    try { Copy-Tree $src $Dest } catch {
        $why = $_
        try { Copy-Tree $old $Dest } catch {}
        throw $why
    }
} catch {
    "$_" | Out-File $ErrFile -Encoding utf8
}
Start-Process (Join-Path $Dest 'cameras.exe') -WorkingDirectory $Dest
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versoes() {
        assert!(is_newer("v99.0.0") && !is_newer(env!("CARGO_PKG_VERSION")) && !is_newer("v0.2.9"));
        assert!(parse_version("v0.10.0") > parse_version("0.9.9"));
    }

    #[test]
    fn avisa_como_terminou_a_atualizacao() {
        let d = std::env::temp_dir().join(format!("atrio-atualizacao-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        assert_eq!(finished(&d), None);
        std::fs::write(target_file(&d), format!("v{}", env!("CARGO_PKG_VERSION"))).unwrap();
        assert_eq!(finished(&d), Some(Ok(env!("CARGO_PKG_VERSION").into())));
        std::fs::write(target_file(&d), "v99.0.0").unwrap();
        std::fs::write(error_file(&d), "\u{feff}Sem espaço.\r\n").unwrap();
        assert_eq!(finished(&d), Some(Err("Sem espaço.".into())));
        assert_eq!(finished(&d), None, "avisa uma vez só");
        let _ = std::fs::remove_dir_all(d);
    }

    /// Deixa o script num arquivo para ser testado fora daqui.
    #[test]
    #[ignore]
    fn grava_o_script() {
        std::fs::write(std::env::var("SCRIPT").unwrap(), SCRIPT).unwrap();
    }
}
