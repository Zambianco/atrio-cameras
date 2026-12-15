// Sem janela preta de terminal atrás do programa.
#![windows_subsystem = "windows"]

mod backup;
mod config;
mod diag;
mod export;
mod guard;
mod isapi;
mod jobs;
mod layout;
mod live;
mod log;
mod pin;
mod playback;
#[cfg(feature = "roteiro")]
mod roteiro;
mod setup;
mod signature;
mod stream;
mod theme;
mod update;

use std::time::{Duration, Instant};

use config::{Camera, Config};
use eframe::egui::{self, vec2, Align2, Color32, FontId, Key, Sense, TextureHandle};
use playback::{Action, Playback};
use setup::{Outcome, Setup};
use stream::Stream;
use theme::{Icon, PanZoom};

/// Uma câmera do mosaico. `tiles[i]` corresponde a `cameras[i]` e `cfg.cameras[i]`.
struct Tile {
    sub: Stream,
    tex: Option<TextureHandle>,
}

struct Zoom {
    index: usize,
    stream: Stream,
    tex: Option<TextureHandle>,
    /// Imagem que está na tela, para a foto.
    shot: Option<std::sync::Arc<stream::Frame>>,
    preview: Option<TextureHandle>,
    pan: PanZoom,
}

#[derive(PartialEq, Clone, Copy)]
enum Section {
    Live,
    Playback,
}

struct App {
    cfg: Config,
    cameras: Vec<Camera>,
    tiles: Vec<Tile>,
    zoom: Option<Zoom>,
    edit: Option<live::Edit>,
    pin: Option<pin::Prompt>,
    page: usize,
    section: Section,
    playback: Playback,
    setup: Option<Setup>,
    fullscreen: bool,
    fullscreen_at: Option<Instant>,
    updater: update::Updater,
    jobs: jobs::Jobs,
    daily: backup::Daily,
    /// Senha do administrador para entrar em Ajustes.
    ask_admin: Option<pin::Prompt>,
    #[cfg(feature = "roteiro")]
    roteiro: roteiro::Roteiro,
}

fn load_config() -> Option<Config> {
    // 1) cameras.toml ao lado do programa (modo avançado)  2) configuração salva pelo app
    Config::load("cameras.toml").ok().filter(|c| !c.cameras.is_empty()).or_else(Config::load_saved)
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::apply(&cc.egui_ctx);
        let mut app = App {
            cfg: Config::empty(),
            cameras: vec![],
            tiles: vec![],
            zoom: None,
            edit: None,
            pin: None,
            page: 0,
            section: Section::Live,
            playback: Playback::new(),
            setup: None,
            fullscreen: false,
            fullscreen_at: None,
            updater: update::Updater::new(),
            jobs: jobs::Jobs::new(),
            daily: backup::Daily::new(),
            ask_admin: None,
            #[cfg(feature = "roteiro")]
            roteiro: roteiro::Roteiro::load(),
        };
        match load_config() {
            Some(cfg) => app.apply(&cc.egui_ctx, cfg),
            None => {
                app.cfg = Config::load_without_password().unwrap_or_else(Config::empty);
                app.setup = Some(Setup::new(&app.cfg));
            }
        }
        app
    }

    /// Passa a usar esta configuração. Os streams são ligados depois, em `sync_streams`.
    fn apply(&mut self, ctx: &egui::Context, mut cfg: Config) {
        if cfg.view > cfg.views.len() {
            cfg.view = 0;
        }
        // A senha pode ter sido corrigida: volta a tentar.
        stream::forget_denied();
        self.cameras = cfg.cameras();
        let tile = |c: &Camera| Tile { sub: Stream::new(c.url_sub.clone(), ctx.clone()), tex: None };
        self.tiles = self.cameras.iter().map(tile).collect();
        self.cfg = cfg;
        self.zoom = None;
        self.page = 0;
        self.setup = None;
        self.section = Section::Live;
        self.playback = Playback::new();
    }

    fn set_fullscreen(&mut self, ctx: &egui::Context, on: bool) {
        self.fullscreen = on;
        self.fullscreen_at = Some(Instant::now());
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(on));
    }

    fn open_recording(&mut self, ctx: &egui::Context, cam: usize) {
        self.zoom = None;
        self.section = Section::Playback;
        self.playback.open_recent(ctx, &self.cameras, cam);
    }

    /// Só as câmeras visíveis puxam vídeo.
    fn sync_streams(&mut self) {
        let live = self.section == Section::Live && self.zoom.is_none() && self.setup.is_none();
        let shown = if live { self.shown() } else { vec![] };
        for (i, t) in self.tiles.iter_mut().enumerate() {
            let want = shown.contains(&i);
            if want && !t.sub.is_wanted() {
                t.sub.start();
            } else if !want && t.sub.is_wanted() {
                t.sub.stop();
            }
        }
    }

    fn sidebar(&mut self, ctx: &egui::Context) {
        let mut clicked = None;
        let frame = egui::Frame::new().fill(theme::BG).inner_margin(6.0);
        egui::SidePanel::left("nav").exact_width(84.0).resizable(false).frame(frame).show(ctx, |ui| {
            let items = [
                (Icon::Camera, "Ao vivo", self.setup.is_none() && self.section == Section::Live),
                (Icon::History, "Gravações", self.setup.is_none() && self.section == Section::Playback),
                (Icon::Sliders, "Ajustes", self.setup.is_some()),
            ];
            for (i, (icon, label, on)) in items.into_iter().enumerate() {
                if i == 2 {
                    ui.add_space((ui.available_height() - 74.0).max(0.0));
                }
                let (rect, r) = ui.allocate_exact_size(vec2(72.0, 66.0), Sense::click());
                let (fill, color) = match (on, r.hovered()) {
                    (true, _) => (theme::ACCENT, theme::ON_ACCENT),
                    (_, true) => (theme::HOVER, theme::TEXT),
                    _ => (Color32::TRANSPARENT, theme::MUTED),
                };
                let p = ui.painter();
                p.rect_filled(rect, 8.0, fill);
                theme::icon(p, rect.center_top() + vec2(0.0, 24.0), 22.0, icon, color);
                let at = rect.center_bottom() - vec2(0.0, 9.0);
                p.text(at, Align2::CENTER_BOTTOM, label, FontId::proportional(13.0), color);
                if r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    clicked = Some(i);
                }
            }
        });
        match clicked {
            Some(0) => {
                self.setup = None;
                self.section = Section::Live;
                self.zoom = None;
                self.playback.close();
            }
            Some(1) => {
                self.setup = None;
                if self.section != Section::Playback {
                    let cam = self.zoom.as_ref().map(|z| z.index).or(self.shown().first().copied()).unwrap_or(0);
                    self.open_recording(ctx, cam);
                }
            }
            Some(_) if self.setup.is_none() => match &self.cfg.admin {
                Some(a) => self.ask_admin = Some(pin::Prompt::new(pin::Goal::Admin, "Ajustes", Some(a.clone()))),
                None => self.open_setup(),
            },
            _ => {}
        }
    }

    fn open_setup(&mut self) {
        self.zoom = None;
        self.section = Section::Live;
        self.playback.close();
        self.setup = Some(Setup::new(&self.cfg));
    }

    fn ask_admin_ui(&mut self, ctx: &egui::Context) {
        let Some(p) = &mut self.ask_admin else { return };
        match p.ui(ctx) {
            pin::Answer::Stay => {}
            pin::Answer::Granted => {
                self.ask_admin = None;
                self.open_setup();
            }
            pin::Answer::Recovered => {
                self.ask_admin = None;
                self.open_setup();
                if let Some(s) = &mut self.setup {
                    s.new_password();
                }
            }
            _ => self.ask_admin = None,
        }
        // As teclas são da janelinha, e não da câmera que está atrás dela.
        ctx.input_mut(|i| {
            for k in [Key::Escape, Key::ArrowLeft, Key::ArrowRight, Key::Space] {
                i.consume_key(egui::Modifiers::NONE, k);
            }
        });
    }

    /// Avisa quando o backup diário parou de ser feito.
    fn backup_alert(&mut self, ctx: &egui::Context) {
        let Some(text) = self.daily.alert(&self.cfg) else { return };
        egui::TopBottomPanel::bottom("backup_bar").frame(theme::bar()).show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(theme::DANGER, format!("{text} Avise o administrador."));
                if ui.button("Fechar").clicked() {
                    self.daily.dismiss();
                }
            });
        });
    }
}

impl eframe::App for App {
    #[cfg(feature = "roteiro")]
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        self.roteiro.hook(ctx, raw);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.jobs.shutdown();
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if ctx.input(|i| i.key_pressed(Key::F11)) {
            self.set_fullscreen(ctx, !self.fullscreen);
        }
        // Durante a organização, a configuração ainda pode ser cancelada.
        if self.edit.is_none() {
            self.daily.tick(ctx, &self.cfg);
        }
        self.updater.ui(ctx);
        self.backup_alert(ctx);
        self.jobs.ui(ctx);
        // Durante a organização o menu some: só se sai por Concluir ou Cancelar.
        if !self.fullscreen && self.edit.is_none() && !self.cameras.is_empty() {
            self.sidebar(ctx);
        }
        self.ask_admin_ui(ctx);

        self.page = self.page.min(self.pages() - 1);
        self.sync_streams();
        for t in &mut self.tiles {
            t.sub.tick();
        }
        if let Some(z) = &mut self.zoom {
            z.stream.tick();
        }
        ctx.request_repaint_after(Duration::from_millis(500));

        if let Some(s) = &mut self.setup {
            match s.ui(ctx, &self.cfg, &self.daily) {
                Outcome::Save(cfg) => self.apply(ctx, cfg),
                Outcome::Cancel => self.setup = None,
                Outcome::Changed(cfg) => {
                    if cfg.backup_dir != self.cfg.backup_dir {
                        self.daily.restart();
                    }
                    self.cfg = cfg;
                }
                Outcome::Restored(cfg) if cfg.password.is_empty() => {
                    // Outro PC ou outro NVR: falta digitar a senha.
                    self.apply(ctx, Config::empty());
                    self.setup = Some(Setup::new(&cfg));
                    self.cfg = cfg;
                }
                Outcome::Restored(cfg) => self.apply(ctx, cfg),
                Outcome::Stay => {}
            }
            return;
        }
        match self.section {
            Section::Live => self.live_ui(ctx),
            Section::Playback => {
                self.playback.tick(ctx, &self.cameras);
                if let Action::Live(cam) = self.playback.ui(ctx, &self.cameras, &mut self.jobs) {
                    self.playback.close();
                    self.section = Section::Live;
                    self.open_zoom(ctx, cam);
                } else if self.fullscreen && ctx.input(|i| i.key_pressed(Key::Escape)) {
                    self.set_fullscreen(ctx, false);
                }
            }
        }
    }
}

/// Na pasta portátil (ver empacotar.ps1) o GStreamer vai junto do programa: usa só esse, e não um
/// que esteja instalado no PC.
fn use_bundled_gstreamer() {
    let Some(plugins) = std::env::current_exe().ok().and_then(|e| Some(e.parent()?.join("gstreamer-1.0"))) else { return };
    if !plugins.is_dir() {
        return;
    }
    std::env::set_var("GST_PLUGIN_SYSTEM_PATH_1_0", &plugins);
    std::env::remove_var("GST_PLUGIN_PATH");
    std::env::remove_var("GST_PLUGIN_PATH_1_0");
    if let Some(dir) = std::env::var_os("LOCALAPPDATA").map(|d| std::path::Path::new(&d).join("Cameras")) {
        let _ = std::fs::create_dir_all(&dir);
        std::env::set_var("GST_REGISTRY_1_0", dir.join("gstreamer.bin"));
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    use_bundled_gstreamer();
    gstreamer::init()?;
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--teste") {
        return diag::run(&args);
    }
    log::catch_panics();
    let viewport = egui::ViewportBuilder::default().with_title("Atrio-camera").with_inner_size([1600.0, 900.0]);
    let viewport = viewport.with_min_inner_size([960.0, 600.0]);
    // O do executável (build.rs) não chega à janela: sem isto aparece o ícone do egui.
    let icon = eframe::icon_data::from_png_bytes(include_bytes!("../icone/icone-256.png"))?;
    let viewport = viewport.with_icon(icon);
    #[cfg(feature = "roteiro")]
    let viewport = match std::env::var("LARGURA").ok().and_then(|l| l.parse::<f32>().ok()) {
        Some(w) => viewport.with_inner_size([w, 720.0]),
        None => viewport,
    };
    // Nos testes automáticos a janela não rouba o foco nem maximiza.
    let viewport = if cfg!(feature = "roteiro") { viewport.with_active(false) } else { viewport.with_maximized(true) };
    let options = eframe::NativeOptions { viewport, ..Default::default() };
    eframe::run_native("Atrio-camera", options, Box::new(|cc| Ok(Box::new(App::new(cc))))).map_err(|e| format!("{e}").into())
}
