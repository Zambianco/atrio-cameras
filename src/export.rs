//! Salva um trecho gravado em MP4. Os quadros vão para o arquivo como o NVR os enviou, sem refazer a
//! compressão: não perde qualidade nem pesa no PC.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{Duration as Span, NaiveDateTime};
use gstreamer as gst;
use gstreamer::prelude::*;

use crate::log;
use crate::stream;

/// Segundos a mais no fim: a gravação só pode começar num quadro completo, às vezes um pouco antes do
/// horário pedido, e o fim não pode ficar de fora.
const MARGIN: f32 = 5.0;
/// O NVR manda todos os quadros também em 8x: um minuto de gravação sai em uns 8 segundos.
pub const SPEED: u32 = 8;

#[derive(Default)]
struct Seen {
    /// Marca de tempo do primeiro e do último quadro, em milissegundos.
    first: Option<u64>,
    last: u64,
    frames: u64,
    at: Option<Instant>,
    full: bool,
    bad_codec: Option<String>,
}

impl Seen {
    fn secs(&self) -> f32 {
        self.first.map_or(0.0, |f| self.last.saturating_sub(f) as f32 / 1000.0)
    }
}

/// Grava `secs` segundos a partir de `start` (horário do NVR) e devolve quantos foram gravados.
/// Escreve direto em `file`: quem chama cuida do nome provisório.
pub fn clip(
    base: &str,
    start: NaiveDateTime,
    secs: f32,
    speed: u32,
    file: &Path,
    cancel: &AtomicBool,
    progress: &dyn Fn(f32),
) -> Result<f32, String> {
    let end = start + Span::seconds((secs + MARGIN).ceil() as i64);
    let (a, b) = (start.format("%Y%m%dT%H%M%SZ"), end.format("%Y%m%dT%H%M%SZ"));
    let range = format!("{a}-{b}");
    let build = |e: gst::glib::BoolError| format!("Não consegui preparar o vídeo: {e}");

    let pipeline = gst::Pipeline::new();
    let src = stream::source(&format!("{base}?starttime={a}&endtime={b}")).map_err(build)?;
    stream::request_range(&src, range.clone(), speed);
    pipeline.add(&src).map_err(build)?;

    let seen = Arc::new(Mutex::new(Seen::default()));
    let (weak, shared, location) = (pipeline.downgrade(), seen.clone(), file.to_path_buf());
    let limit = ((secs + MARGIN) * 1000.0) as u64;
    src.connect_pad_added(move |_, pad| {
        let Some(pipe) = weak.upgrade() else { return };
        let codec = stream::codec(pad);
        let desc = match codec.as_str() {
            "H264" => "rtph264depay ! h264parse name=parse ! video/x-h264,stream-format=avc,alignment=au",
            "H265" => "rtph265depay ! h265parse name=parse ! video/x-h265,stream-format=hvc1,alignment=au",
            _ => {
                shared.lock().unwrap().bad_codec = Some(codec);
                return;
            }
        };
        let desc = format!("{desc} ! queue ! mp4mux ! filesink name=file async=false sync=false");
        let Ok(bin) = gst::parse::bin_from_description(&desc, true) else { return };
        bin.set_property("name", "clip");
        if let Some(f) = bin.by_name("file") {
            f.set_property("location", location.to_string_lossy().as_ref());
        }
        let seen = shared.clone();
        if let Some(out) = bin.by_name("parse").and_then(|p| p.static_pad("src")) {
            out.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
                let Some(buf) = info.buffer() else { return gst::PadProbeReturn::Ok };
                let mut s = seen.lock().unwrap();
                s.at = Some(Instant::now());
                let Some(t) = buf.pts().map(|t| t.mseconds()) else { return gst::PadProbeReturn::Drop };
                // O arquivo precisa começar por um quadro completo.
                if s.full || (s.first.is_none() && buf.flags().contains(gst::BufferFlags::DELTA_UNIT)) {
                    return gst::PadProbeReturn::Drop;
                }
                let first = *s.first.get_or_insert(t);
                s.last = s.last.max(t);
                s.frames += 1;
                s.full = t.saturating_sub(first) >= limit;
                gst::PadProbeReturn::Ok
            });
        }
        if pipe.add(&bin).is_ok() && bin.sync_state_with_parent().is_ok() {
            if let Some(target) = bin.static_pad("sink") {
                let _ = pad.link(&target);
            }
        }
    });

    let result = run(&pipeline, &seen, secs, cancel, progress);
    let _ = pipeline.set_state(gst::State::Null);
    { let s = seen.lock().unwrap(); log::write(&format!("exportação {range}: {} quadros, {:.0} s, {:?}", s.frames, s.secs(), result)); }
    result
}

fn run(pipeline: &gst::Pipeline, seen: &Mutex<Seen>, secs: f32, cancel: &AtomicBool, progress: &dyn Fn(f32)) -> Result<f32, String> {
    pipeline.set_state(gst::State::Playing).map_err(|_| "Não consegui iniciar o vídeo.".to_string())?;
    let bus = pipeline.bus().ok_or("Não consegui iniciar o vídeo.")?;
    let started = Instant::now();
    // Depois de pedir o fim, o arquivo ainda precisa ser fechado (é quando o MP4 ganha o índice).
    let mut closing: Option<Instant> = None;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("Cancelado.".into());
        }
        let msg = bus.timed_pop_filtered(gst::ClockTime::from_mseconds(100), &[gst::MessageType::Eos, gst::MessageType::Error]);
        let (got, idle, full) = {
            let s = seen.lock().unwrap();
            if let Some(c) = &s.bad_codec {
                return Err(format!("Esta gravação está num formato que o programa não salva ({c})."));
            }
            (s.secs(), s.at.unwrap_or(started).elapsed(), s.full)
        };
        progress((got / secs).min(1.0));
        match msg.as_ref().map(|m| m.view()) {
            Some(gst::MessageView::Eos(_)) if got > 0.0 => return Ok(got),
            Some(gst::MessageView::Eos(_)) => return Err("O NVR não enviou imagem desse horário.".into()),
            Some(gst::MessageView::Error(e)) if closing.is_none() => {
                log::write(&format!("exportação: {} | {:?}", e.error(), e.debug()));
                return Err(stream::Problem::from_error(e).text().into());
            }
            _ => {}
        }
        match closing {
            Some(t) if t.elapsed() > Duration::from_secs(30) => return Err("Não consegui fechar o arquivo de vídeo.".into()),
            Some(_) => {}
            None => {
                let stalled = idle > Duration::from_secs(15);
                // Alguns NVRs só param de enviar no fim do trecho, sem avisar.
                if full || (got >= secs - 1.0 && idle > Duration::from_secs(3)) {
                    let target = pipeline.by_name("clip").and_then(|b| b.static_pad("sink"));
                    if let Some(t) = target {
                        t.send_event(gst::event::Eos::new());
                    }
                    closing = Some(Instant::now());
                } else if stalled {
                    return Err("O NVR parou de enviar o vídeo. Tente de novo.".into());
                }
            }
        }
    }
}
