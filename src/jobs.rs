//! Fotos e vídeos salvos no PC, feitos fora da interface. Mostra o andamento na parte de baixo da janela.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use chrono::{NaiveDate, NaiveDateTime};
use eframe::egui::{self, RichText};

use crate::stream::Frame;
use crate::{export, log, theme};

struct Notice {
    text: String,
    error: bool,
    file: Option<PathBuf>,
    at: Instant,
}

impl Notice {
    fn new(error: bool, text: String, file: Option<PathBuf>) -> Self {
        Notice { text, error, file, at: Instant::now() }
    }
}

/// Uma exportação de cada vez.
struct Running {
    name: String,
    /// De 0 a 1000.
    progress: Arc<AtomicU32>,
    cancel: Arc<AtomicBool>,
    /// A pessoa já escolheu onde salvar.
    chosen: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

enum Msg {
    Photo(Notice),
    /// `None` = a pessoa desistiu de escolher onde salvar.
    Export(Option<Notice>),
}

pub struct Jobs {
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    running: Option<Running>,
    notice: Option<Notice>,
}

/// O que exportar: cada item de `parts` é um pedaço sem interrupção, em segundos do dia.
pub struct Clip {
    pub camera: String,
    pub base: String,
    pub date: NaiveDate,
    pub parts: Vec<(f32, f32)>,
}

/// Partes do período escolhido que têm gravação.
pub fn recorded_parts(segments: &[(f32, f32)], a: f32, b: f32) -> Vec<(f32, f32)> {
    segments.iter().map(|s| (s.0.max(a), s.1.min(b))).filter(|p| p.1 - p.0 >= 1.0).collect()
}

/// Tira do nome o que o Windows não aceita em arquivos.
fn safe_name(s: &str) -> String {
    let s: String = s.chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { '-' } else { c }).collect();
    s.trim().trim_end_matches('.').to_string()
}

pub fn at(date: NaiveDate, secs: f32) -> NaiveDateTime {
    date.and_hms_opt(0, 0, 0).unwrap() + chrono::Duration::seconds(secs as i64)
}

fn file_name(camera: &str, when: NaiveDateTime, ext: &str) -> String {
    format!("{} {}.{ext}", safe_name(camera), when.format("%Y-%m-%d %Hh%Mm%S"))
}

/// Se já existe, acrescenta " (2)", " (3)"...
fn free_path(p: PathBuf) -> PathBuf {
    if !p.exists() {
        return p;
    }
    let stem = p.file_stem().unwrap_or_default().to_string_lossy().to_string();
    let ext = p.extension().unwrap_or_default().to_string_lossy().to_string();
    (2..).map(|n| p.with_file_name(format!("{stem} ({n}).{ext}"))).find(|p| !p.exists()).unwrap()
}

/// Nos testes automáticos, tudo vai para uma pasta de teste.
fn test_dir() -> Option<PathBuf> {
    std::env::var_os("EXPORTAR").filter(|_| cfg!(feature = "roteiro")).map(PathBuf::from)
}

fn save_photo(f: &Frame, camera: &str, when: NaiveDateTime) -> Result<PathBuf, String> {
    let dir = test_dir().or_else(|| Some(dirs::picture_dir()?.join("Atrio-camera"))).ok_or("não encontrei a pasta Imagens")?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let file = free_path(dir.join(file_name(camera, when, "png")));
    write_png(f, &file)?;
    Ok(file)
}

/// Monta a imagem toda antes de escrever: fechar o programa no meio não deixa um arquivo estragado.
fn write_png(f: &Frame, file: &Path) -> Result<(), String> {
    let mut out = vec![];
    let mut e = png::Encoder::new(&mut out, f.w as u32, f.h as u32);
    e.set_color(png::ColorType::Rgb);
    e.set_depth(png::BitDepth::Eight);
    e.set_compression(png::Compression::Fast);
    let rgb: Vec<u8> = f.data.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect();
    let mut w = e.write_header().map_err(|e| e.to_string())?;
    w.write_image_data(&rgb).map_err(|e| e.to_string())?;
    w.finish().map_err(|e| e.to_string())?;
    std::fs::write(file, out).map_err(|e| e.to_string())
}

impl Jobs {
    pub fn new() -> Self {
        let (tx, rx) = channel();
        Jobs { tx, rx, running: None, notice: None }
    }

    pub fn busy(&self) -> bool {
        self.running.is_some()
    }

    pub fn fail(&mut self, text: &str) {
        self.notice = Some(Notice::new(true, text.into(), None));
    }

    pub fn photo(&self, ctx: &egui::Context, frame: Arc<Frame>, camera: &str, when: NaiveDateTime) {
        let (tx, ctx, camera) = (self.tx.clone(), ctx.clone(), camera.to_string());
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Photo(match save_photo(&frame, &camera, when) {
                Ok(f) => Notice::new(false, "Foto salva em Imagens, na pasta Atrio-camera.".into(), Some(f)),
                Err(e) => Notice::new(true, format!("Não consegui salvar a foto: {e}"), None),
            }));
            ctx.request_repaint();
        });
    }

    pub fn export(&mut self, ctx: &egui::Context, clip: Clip) {
        if self.busy() || clip.parts.is_empty() {
            return;
        }
        self.notice = None;
        let (progress, cancel, chosen) = <(Arc<AtomicU32>, Arc<AtomicBool>, Arc<AtomicBool>)>::default();
        let (tx, ctx, name) = (self.tx.clone(), ctx.clone(), clip.camera.clone());
        let (p, c, ch) = (progress.clone(), cancel.clone(), chosen.clone());
        let thread = std::thread::spawn(move || {
            let notice = ask_where(&clip).map(|file| {
                ch.store(true, Ordering::Relaxed);
                let show = |v: f32| {
                    p.store((v * 1000.0) as u32, Ordering::Relaxed);
                    ctx.request_repaint();
                };
                match export_to(&clip, &file, &c, &show) {
                    Ok(text) => Notice::new(false, text, Some(file)),
                    Err(e) => Notice::new(true, format!("O vídeo não foi salvo. {e}"), None),
                }
            });
            let _ = tx.send(Msg::Export(notice));
            ctx.request_repaint();
        });
        self.running = Some(Running { name, progress, cancel, chosen, thread });
    }

    /// Ao fechar o programa: interrompe e apaga o vídeo pela metade.
    pub fn shutdown(&mut self) {
        if let Some(r) = self.running.take().filter(|r| r.chosen.load(Ordering::Relaxed)) {
            r.cancel.store(true, Ordering::Relaxed);
            let _ = r.thread.join();
        }
    }

    pub fn ui(&mut self, ctx: &egui::Context) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Photo(n) => self.notice = Some(n),
                Msg::Export(n) => {
                    self.running = None;
                    self.notice = n;
                }
            }
        }
        if let Some(r) = self.running.as_ref().filter(|r| r.chosen.load(Ordering::Relaxed)) {
            egui::TopBottomPanel::bottom("export_bar").frame(theme::bar()).show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(format!("Salvando vídeo: {}", r.name));
                    let v = r.progress.load(Ordering::Relaxed) as f32 / 1000.0;
                    ui.add(egui::ProgressBar::new(v).desired_width(220.0));
                    ui.label(format!("{:.0}%", v * 100.0));
                    if ui.button("Cancelar").clicked() {
                        r.cancel.store(true, Ordering::Relaxed);
                    }
                });
            });
        }
        // Sucesso some sozinho; erro fica até alguém ler.
        if self.notice.as_ref().is_some_and(|n| !n.error && n.at.elapsed() > Duration::from_secs(20)) {
            self.notice = None;
        }
        let Some(n) = &self.notice else { return };
        let mut close = false;
        egui::TopBottomPanel::bottom("notice_bar").frame(theme::bar()).show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(&n.text).color(if n.error { theme::DANGER } else { theme::TEXT }));
                if let Some(f) = &n.file {
                    if ui.button("Mostrar na pasta").clicked() {
                        show_in_folder(f);
                        close = true;
                    }
                }
                close |= ui.button("Fechar").clicked();
            });
        });
        if close {
            self.notice = None;
        }
    }
}

fn ask_where(clip: &Clip) -> Option<PathBuf> {
    let name = file_name(&clip.camera, at(clip.date, clip.parts[0].0), "mp4");
    if let Some(dir) = test_dir() {
        return Some(dir.join(name));
    }
    let mut d = rfd::FileDialog::new().add_filter("Vídeo MP4", &["mp4"]).set_file_name(name);
    if let Some(v) = dirs::video_dir() {
        d = d.set_directory(v);
    }
    d.save_file().map(|p| if p.extension().is_some() { p } else { p.with_extension("mp4") })
}

/// Escreve com nome provisório: um arquivo com o nome final está sempre completo.
fn export_to(clip: &Clip, file: &Path, cancel: &AtomicBool, show: &dyn Fn(f32)) -> Result<String, String> {
    let total: f32 = clip.parts.iter().map(|p| p.1 - p.0).sum();
    let (mut done, mut short) = (0.0, false);
    let tmp = file.with_extension("mp4.parte");
    for (i, (a, b)) in clip.parts.iter().enumerate() {
        let secs = b - a;
        let progress = |v: f32| show((done + v * secs) / total);
        let saved = export::clip(&clip.base, at(clip.date, *a), secs, export::SPEED, &tmp, cancel, &progress).and_then(|got| {
            let to = if i == 0 {
                file.to_path_buf()
            } else {
                let stem = file.file_stem().unwrap_or_default().to_string_lossy();
                free_path(file.with_file_name(format!("{stem} parte {}.mp4", i + 1)))
            };
            std::fs::rename(&tmp, &to).map_err(|e| e.to_string())?;
            Ok(got)
        });
        match saved {
            Ok(got) => short |= got < secs - 3.0,
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(if i > 0 { format!("{e} Só {i} de {} partes foram salvas.", clip.parts.len()) } else { e });
            }
        }
        done += secs;
    }
    let mut text = match clip.parts.len() {
        1 => "Vídeo salvo.".to_string(),
        n => format!("Vídeo salvo em {n} arquivos, porque há intervalos sem gravação."),
    };
    if short {
        text.push_str(" Atenção: o NVR enviou menos tempo do que o pedido. Confira o vídeo.");
    }
    Ok(text)
}

pub fn show_in_folder(file: &Path) {
    use std::os::windows::process::CommandExt;
    // O Explorer só entende este argumento com as aspas no lugar certo.
    if let Err(e) = std::process::Command::new("explorer").raw_arg(format!("/select,\"{}\"", file.display())).spawn() {
        log::write(&format!("não consegui abrir a pasta: {e}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exporta_so_o_que_tem_gravacao() {
        let s = [(0.0, 100.0), (200.0, 300.0), (400.0, 500.0)];
        assert_eq!(recorded_parts(&s, 50.0, 250.0), [(50.0, 100.0), (200.0, 250.0)]);
        assert_eq!(recorded_parts(&s, 110.0, 190.0), []);
    }

    #[test]
    fn nomes_de_arquivo() {
        assert_eq!(safe_name("Portão 1/2: \"rua\"."), "Portão 1-2- -rua-");
    }

    #[test]
    fn foto_em_png() {
        let file = std::env::temp_dir().join(format!("atrio-foto-{}.png", std::process::id()));
        write_png(&Frame { w: 2, h: 1, data: vec![1, 2, 3, 255, 4, 5, 6, 255] }, &file).unwrap();
        let mut r = png::Decoder::new(std::io::BufReader::new(std::fs::File::open(&file).unwrap())).read_info().unwrap();
        let mut buf = vec![0; 6];
        r.next_frame(&mut buf).unwrap();
        assert_eq!(buf, [1, 2, 3, 4, 5, 6]);
        drop(r);
        let _ = std::fs::remove_file(file);
    }
}
