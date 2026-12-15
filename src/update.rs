//! Atualização automática: pergunta ao GitHub se há uma versão (Release) mais nova e, se o usuário
//! aceitar, baixa o zip, fecha o programa, troca os arquivos e abre de novo.
//!
//! Para publicar uma versão: aumente `version` no Cargo.toml, rode empacotar.ps1 e crie no GitHub uma
//! Release com a tag `v<versão>` anexando pacote\Cameras.zip (usado aqui) e pacote\Instalar-Atrio-camera.exe.

use std::io::Read;
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;

use eframe::egui::{self, RichText};

use crate::theme;

/// "dono/repositório" no GitHub. Enquanto não for preenchido, o programa não procura atualizações.
const REPO: &str = "Zambianco/atrio-cameras";

pub struct Release {
    version: String,
    url: String,
}

enum Msg {
    Found(Option<Release>),
    Ready,
    Failed(String),
}

pub struct Updater {
    release: Option<Release>,
    busy: bool,
    error: Option<String>,
    dismissed: bool,
    rx: Receiver<Msg>,
}

impl Updater {
    pub fn new(ctx: &egui::Context) -> Self {
        let (tx, rx) = channel();
        if !REPO.contains("OWNER") && !cfg!(feature = "roteiro") {
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                // Sem internet ou sem release: segue sem avisar.
                if let Ok(found) = check() {
                    let _ = tx.send(Msg::Found(found));
                    ctx.request_repaint();
                }
            });
        }
        Updater { release: None, busy: false, error: None, dismissed: false, rx }
    }

    fn install(&mut self, ctx: &egui::Context, url: String) {
        let (tx, rx) = channel();
        self.rx = rx;
        self.busy = true;
        self.error = None;
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let msg = match download_and_launch(&url) {
                Ok(()) => Msg::Ready,
                Err(e) => Msg::Failed(e),
            };
            let _ = tx.send(msg);
            ctx.request_repaint();
        });
    }

    /// Mostra o aviso na parte de baixo da janela, quando há versão nova.
    pub fn ui(&mut self, ctx: &egui::Context) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Found(r) => self.release = r,
                Msg::Ready => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
                Msg::Failed(e) => {
                    self.busy = false;
                    self.error = Some(e);
                }
            }
        }
        let Some(url) = self.release.as_ref().map(|r| r.url.clone()) else { return };
        if self.dismissed && !self.busy {
            return;
        }
        let version = self.release.as_ref().map(|r| r.version.clone()).unwrap_or_default();
        let mut install = false;
        let mut dismiss = false;
        egui::TopBottomPanel::bottom("update_bar").frame(theme::bar()).show(ctx, |ui| {
            ui.horizontal(|ui| {
                if self.busy {
                    ui.spinner();
                    ui.label("Baixando a atualização… o programa vai reabrir sozinho.");
                    return;
                }
                ui.label(format!("Nova versão disponível: {version}"));
                if let Some(e) = &self.error {
                    ui.label(RichText::new(format!("Falhou: {e}")).color(theme::DANGER));
                }
                if theme::primary(ui, "Atualizar agora").clicked() {
                    install = true;
                }
                if ui.button("Depois").clicked() {
                    dismiss = true;
                }
            });
        });
        if install {
            self.install(ctx, url);
        }
        if dismiss {
            self.dismissed = true;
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

fn check() -> Result<Option<Release>, String> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let text = agent().get(&url).set("Accept", "application/vnd.github+json").call().map_err(|e| e.to_string())?
        .into_string().map_err(|e| e.to_string())?;
    let json: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let tag = json["tag_name"].as_str().ok_or("sem tag_name")?;
    if parse_version(tag) <= parse_version(env!("CARGO_PKG_VERSION")) {
        return Ok(None);
    }
    let assets = json["assets"].as_array().ok_or("sem assets")?;
    let zips = || assets.iter().filter(|a| a["name"].as_str().is_some_and(|n| n.to_lowercase().ends_with(".zip")));
    let asset = zips().find(|a| a["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case("cameras.zip"))).or_else(|| zips().next());
    let url = asset.and_then(|a| a["browser_download_url"].as_str()).ok_or("release sem zip")?;
    Ok(Some(Release { version: tag.to_string(), url: url.to_string() }))
}

/// Baixa o zip e deixa um script esperando este programa fechar para copiar os arquivos e reabrir.
fn download_and_launch(url: &str) -> Result<(), String> {
    if !url.starts_with("https://github.com/") {
        return Err("endereço de download inesperado".into());
    }
    let dir = std::env::temp_dir().join("cameras-update");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let zip = dir.join("Cameras.zip");

    let resp = agent().get(url).call().map_err(|e| e.to_string())?;
    let expected: Option<u64> = resp.header("Content-Length").and_then(|v| v.parse().ok());
    let mut file = std::fs::File::create(&zip).map_err(|e| e.to_string())?;
    let copied = std::io::copy(&mut resp.into_reader().take(1 << 30), &mut file).map_err(|e| e.to_string())?;
    drop(file);
    if expected.is_some_and(|n| n != copied) || copied < 1024 {
        return Err("download incompleto".into());
    }

    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dest = exe.parent().ok_or("pasta do programa não encontrada")?;
    let script = dir.join("atualizar.ps1");
    std::fs::write(&script, SCRIPT).map_err(|e| e.to_string())?;

    use std::os::windows::process::CommandExt;
    std::process::Command::new("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-WindowStyle", "Hidden", "-File"])
        .arg(&script)
        .arg(std::process::id().to_string())
        .arg(&zip)
        .arg(dest)
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .spawn()
        .map_err(|e| e.to_string())?;
    Ok(())
}

const SCRIPT: &str = r#"param($ProcId, $Zip, $Dest)
$ErrorActionPreference = 'Stop'
$log = Join-Path (Split-Path $Zip) 'log.txt'
try {
    try { Wait-Process -Id $ProcId -Timeout 30 } catch {}
    $tmp = Join-Path (Split-Path $Zip) 'novo'
    Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue
    Expand-Archive -Path $Zip -DestinationPath $tmp -Force
    $src = Join-Path $tmp 'Cameras'
    if (-not (Test-Path $src)) { $src = $tmp }
    robocopy $src $Dest /E /R:10 /W:1 | Out-Null
    if ($LASTEXITCODE -ge 8) { throw "robocopy falhou ($LASTEXITCODE)" }
} catch {
    $_ | Out-File $log
}
Start-Process (Join-Path $Dest 'cameras.exe')
"#;
