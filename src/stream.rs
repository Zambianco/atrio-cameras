use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use std::collections::HashMap;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::log;

pub struct Frame {
    pub w: usize,
    pub h: usize,
    pub data: Vec<u8>,
}

#[derive(Default)]
struct Shared {
    frame: Option<Arc<Frame>>,
    last_frame: Option<Instant>,
    error: Option<String>,
    first_pts: Option<u64>,
    last_pts: Option<u64>,
    /// Já chegou vídeo do NVR (mesmo que ainda não tenha virado imagem).
    receiving: bool,
}

/// Por que a imagem não chega.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Problem {
    Auth,
    Unreachable,
    NotFound,
    Refused,
    NoVideo,
    Decode,
}

impl Problem {
    pub fn text(self) -> &'static str {
        match self {
            Problem::Auth => "Usuário ou senha do NVR recusados",
            Problem::Unreachable => "Sem conexão com o NVR",
            Problem::NotFound => "O NVR não encontrou esta câmera",
            Problem::Refused => "O NVR recusou o vídeo desta câmera",
            Problem::NoVideo => "Câmera sem imagem",
            Problem::Decode => "Não consegui abrir o vídeo desta câmera",
        }
    }

    pub fn from_error(e: &gst::message::Error) -> Problem {
        use gst::ResourceError as R;
        if e.src().is_some_and(|s| !from_network(s)) {
            return Problem::Decode;
        }
        match e.error().kind::<R>() {
            Some(R::NotAuthorized) => Problem::Auth,
            Some(R::NotFound) => Problem::NotFound,
            Some(R::OpenRead | R::OpenWrite | R::OpenReadWrite | R::Write | R::Close) => Problem::Unreachable,
            Some(_) => Problem::Refused,
            None => Problem::NoVideo,
        }
    }
}

/// Com a senha errada, dezenas de câmeras tentando ao mesmo tempo fazem o NVR bloquear este PC. Então
/// uma câmera experimenta primeiro, e as outras só entram depois que o NVR aceitar a senha.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Gate {
    Unknown,
    Trying(Instant),
    Open,
    Denied(Instant),
}

const TRYING: Duration = Duration::from_secs(6);
/// Depois de uma recusa, só uma tentativa a cada 5 minutos.
const DENIED: Duration = Duration::from_secs(300);

/// Por NVR e senha: a parte da URL entre "rtsp://" e a barra seguinte.
static GATES: Mutex<Option<HashMap<String, Gate>>> = Mutex::new(None);

fn with_gate<T>(url: &str, f: impl FnOnce(&mut Gate) -> T) -> T {
    let key = url.split("://").nth(1).unwrap_or(url).split('/').next().unwrap_or("");
    f(GATES.lock().unwrap().get_or_insert_default().entry(key.into()).or_insert(Gate::Unknown))
}

/// A configuração mudou: a senha pode ter sido corrigida.
pub fn forget_denied() {
    *GATES.lock().unwrap() = None;
}

impl Gate {
    /// `Err` = esperar; com o motivo, se a senha foi recusada.
    fn enter(&mut self) -> Result<(), Option<Problem>> {
        match *self {
            Gate::Open => Ok(()),
            Gate::Trying(t) if t.elapsed() < TRYING => Err(None),
            Gate::Denied(t) if t.elapsed() < DENIED => Err(Some(Problem::Auth)),
            _ => {
                *self = Gate::Trying(Instant::now());
                Ok(())
            }
        }
    }

    fn failed(&mut self, p: Problem) {
        match p {
            Problem::Auth => *self = Gate::Denied(Instant::now()),
            // Pode voltar com outra senha: experimenta de novo com uma câmera só.
            Problem::Unreachable if !matches!(self, Gate::Denied(_)) => *self = Gate::Unknown,
            _ => {}
        }
    }
}

/// Um stream RTSP (um pipeline GStreamer) com reconexão automática.
pub struct Stream {
    url: String,
    ctx: eframe::egui::Context,
    pipeline: Option<gst::Pipeline>,
    shared: Arc<Mutex<Shared>>,
    started_at: Instant,
    retry_at: Option<Instant>,
    wanted: bool,
    /// true = câmera ao vivo (reconecta sozinho); false = reprodução de gravação.
    live: bool,
    /// Decodifica na GPU; cai para a CPU se a GPU falhar.
    hardware: bool,
    size: Arc<Mutex<(u32, u32)>>,
    /// Reprodução: trecho e velocidade pedidos ao NVR.
    play_headers: Option<(String, u32)>,
    /// Reprodução: já refez o pedido uma vez por falta de imagem.
    asked_again: bool,
    /// Último motivo de falha; some quando a imagem volta.
    problem: Option<Problem>,
    problem_at: Instant,
    /// É a câmera que está experimentando a senha (ver `Gate`).
    trying: bool,
}

impl Stream {
    pub fn new(url: String, ctx: eframe::egui::Context) -> Self {
        Stream {
            url,
            ctx,
            pipeline: None,
            shared: Arc::new(Mutex::new(Shared::default())),
            started_at: Instant::now(),
            retry_at: None,
            wanted: false,
            live: true,
            hardware: ["d3d11h264dec", "d3d11h265dec", "d3d11convert", "d3d11download"].into_iter().all(exists),
            size: Arc::new(Mutex::new((0, 0))),
            play_headers: None,
            asked_again: false,
            problem: None,
            problem_at: Instant::now(),
            trying: false,
        }
    }

    /// Reprodução de gravação do NVR: no ritmo normal, sem reconexão automática.
    /// `range` é "AAAAMMDDTHHMMSSZ-AAAAMMDDTHHMMSSZ", no horário do NVR; `speed` é 1, 2 ou 4.
    pub fn new_playback(url: String, range: String, speed: u32, ctx: eframe::egui::Context) -> Self {
        let mut s = Stream::new(url, ctx);
        s.live = false;
        s.play_headers = Some((range, speed));
        s
    }

    pub fn error(&self) -> Option<String> {
        self.shared.lock().unwrap().error.clone()
    }

    /// Segundos de vídeo já exibidos (None enquanto não chega o primeiro quadro).
    pub fn elapsed(&self) -> Option<f32> {
        let s = self.shared.lock().unwrap();
        Some(s.last_pts?.saturating_sub(s.first_pts?) as f32 / 1000.0)
    }

    /// Tamanho da imagem entregue; (0, 0) = original. Pode mudar com o vídeo rodando.
    pub fn set_size(&mut self, size: (u32, u32)) {
        let mut cur = self.size.lock().unwrap();
        if *cur == size {
            return;
        }
        *cur = size;
        if let Some(f) = self.pipeline.as_ref().and_then(|p| p.by_name("size")) {
            if let Ok(caps) = size_caps(self.hardware, size).parse::<gst::Caps>() {
                f.set_property("caps", caps);
            }
        }
    }

    pub fn start(&mut self) {
        self.wanted = true;
        self.retry_at = None;
        self.launch();
    }

    pub fn is_wanted(&self) -> bool {
        self.wanted
    }

    pub fn stop(&mut self) {
        self.wanted = false;
        self.retry_at = None;
        self.teardown();
        let mut s = self.shared.lock().unwrap();
        s.frame = None;
        s.last_frame = None;
    }

    fn teardown(&mut self) {
        if std::mem::take(&mut self.trying) {
            with_gate(&self.url, |g| {
                if matches!(g, Gate::Trying(_)) {
                    *g = Gate::Unknown;
                }
            });
        }
        if let Some(p) = self.pipeline.take() {
            // Encerrar a conexão espera o NVR responder: fora da interface, para ela não engasgar.
            std::thread::spawn(move || {
                let _ = p.set_state(gst::State::Null);
            });
        }
    }

    fn launch(&mut self) {
        self.teardown();
        // Cada conexão começa do zero. Com a hora do último quadro da conexão anterior, a nova seria
        // dada como travada antes de conseguir abrir, e a câmera nunca voltava.
        self.shared = Arc::default();
        self.started_at = Instant::now();
        if self.live {
            let gate = with_gate(&self.url, |g| g.enter().map(|_| matches!(g, Gate::Trying(_))));
            match gate {
                Ok(trying) => self.trying = trying,
                Err(why) => {
                    if let Some(p) = why {
                        self.note(Some(p));
                    }
                    self.retry_at = Some(Instant::now() + Duration::from_millis(200));
                    return;
                }
            }
        }
        // Por TCP nada se perde nem chega fora de ordem, e o NVR já envia no ritmo certo (inclusive
        // em 2x/4x). Esperar por "perdas" só atrasava: os pacotes próprios da Hikvision contavam como falha.
        let built = (|| -> Result<(gst::Pipeline, gst_app::AppSink), gst::glib::BoolError> {
            let pipeline = gst::Pipeline::new();
            let src = source(&self.url)?;
            let sink = gst_app::AppSink::builder()
                .sync(false)
                .max_buffers(2)
                .drop(true)
                .caps(&gst::Caps::builder("video/x-raw").field("format", "RGBA").build())
                .build();
            pipeline.add(&src)?;
            pipeline.add(&sink)?;
            Ok((pipeline, sink))
        })();
        let (pipeline, sink) = match built {
            Ok(x) => x,
            Err(e) => {
                log::write(&format!("não consegui montar o vídeo: {e}"));
                self.retry_at = Some(Instant::now() + Duration::from_secs(5));
                return;
            }
        };
        let src = pipeline.children().into_iter().find(|c| c.factory().is_some_and(|f| f.name() == "rtspsrc")).unwrap();
        if let Some((range, speed)) = self.play_headers.clone() {
            request_range(&src, range, speed);
        }
        if self.live {
            // O NVR descreveu o vídeo: aceitou a senha. As outras câmeras podem entrar.
            let (url, ctx) = (self.url.clone(), self.ctx.clone());
            src.connect("on-sdp", false, move |_| {
                with_gate(&url, |g| *g = Gate::Open);
                ctx.request_repaint();
                None
            });
        }
        // A cadeia é montada à mão conforme o codec: o decodebin se perde com os pacotes
        // próprios da Hikvision misturados no vídeo e derrubava a conexão ("not-linked").
        let hardware = self.hardware;
        let size = self.size.clone();
        let arrived = self.shared.clone();
        let (weak_pipe, weak_sink) = (pipeline.downgrade(), sink.downgrade());
        src.connect_pad_added(move |_, pad| {
            let (Some(pipe), Some(sink)) = (weak_pipe.upgrade(), weak_sink.upgrade()) else { return };
            let codec = codec(pad);
            let busy = sink.static_pad("sink").map_or(true, |p| p.is_linked());
            let chain = if busy { None } else { decode_chain(&codec, hardware, *size.lock().unwrap()) };
            let desc = chain.clone().unwrap_or_else(|| "fakesink sync=false async=false".into());
            let Ok(bin) = gst::parse::bin_from_description(&desc, true) else {
                log::write(&format!("cadeia de vídeo inválida: {desc}"));
                return;
            };
            if pipe.add(&bin).is_err() {
                return;
            }
            if chain.is_some() {
                let _ = bin.link(&sink);
                let arrived = arrived.clone();
                pad.add_probe(gst::PadProbeType::BUFFER | gst::PadProbeType::BUFFER_LIST, move |_, _| {
                    arrived.lock().unwrap().receiving = true;
                    gst::PadProbeReturn::Remove
                });
            }
            let _ = bin.sync_state_with_parent();
            if let Some(target) = bin.static_pad("sink") {
                let _ = pad.link(&target);
            }
        });
        let shared = self.shared.clone();
        let ctx = self.ctx.clone();
        sink.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_sample(move |sink| {
                    let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    let caps = sample.caps().ok_or(gst::FlowError::Error)?;
                    let st = caps.structure(0).ok_or(gst::FlowError::Error)?;
                    let w = st.get::<i32>("width").map_err(|_| gst::FlowError::Error)? as usize;
                    let h = st.get::<i32>("height").map_err(|_| gst::FlowError::Error)? as usize;
                    let buf = sample.buffer().ok_or(gst::FlowError::Error)?;
                    let map = buf.map_readable().map_err(|_| gst::FlowError::Error)?;
                    if map.len() >= w * h * 4 {
                        let mut s = shared.lock().unwrap();
                        s.frame = Some(Arc::new(Frame { w, h, data: map[..w * h * 4].to_vec() }));
                        s.last_frame = Some(Instant::now());
                        if let Some(t) = buf.pts() {
                            s.first_pts.get_or_insert(t.mseconds());
                            s.last_pts = Some(t.mseconds());
                        }
                        drop(s);
                        ctx.request_repaint();
                    }
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );
        if let Some(gpu) = gpu_context() {
            pipeline.set_context(gpu);
        }
        if pipeline.set_state(gst::State::Playing).is_err() {
            self.retry_at = Some(Instant::now() + Duration::from_secs(5));
            return;
        }
        self.pipeline = Some(pipeline);
    }

    /// Chamar a cada quadro da interface: trata erros, travamentos e reconexão.
    pub fn tick(&mut self) {
        if !self.wanted {
            return;
        }
        if let Some(retry) = self.retry_at {
            if Instant::now() >= retry {
                self.retry_at = None;
                self.launch();
            }
            return;
        }
        let mut failed = false;
        let mut problem = Problem::NoVideo;
        let mut detail = String::new();
        let mut reason: Option<String> = None;
        if let Some(p) = &self.pipeline {
            if let Some(bus) = p.bus() {
                while let Some(msg) = bus.pop() {
                    match msg.view() {
                        gst::MessageView::Error(e) => {
                            // O primeiro erro é a causa; os outros vêm em consequência dele.
                            if !failed {
                                problem = Problem::from_error(e);
                                detail = format!("{} | {}", e.error(), e.debug().unwrap_or_default());
                                reason = Some(problem.text().into());
                            }
                            failed = true;
                        }
                        gst::MessageView::Eos(_) => {
                            reason = Some("Fim da gravação.".into());
                            failed = true;
                        }
                        _ => {}
                    }
                }
            }
        }
        // Travado: sem quadro novo há mais de 8s (ou nunca chegou nada em 15s).
        let (last, receiving) = {
            let s = self.shared.lock().unwrap();
            (s.last_frame, s.receiving)
        };
        // Gravação costuma abrir em menos de 1 s. De vez em quando o NVR não manda nada: pede de novo.
        let waiting = !self.live && !failed && last.is_none() && self.pipeline.is_some();
        if waiting && !self.asked_again && self.started_at.elapsed() > Duration::from_secs(5) {
            log::write(&format!("{}: gravação sem imagem em 5 s; pedindo de novo", self.url));
            self.asked_again = true;
            self.launch();
            return;
        }
        match last {
            Some(t) if self.live && t.elapsed() > Duration::from_secs(8) => failed = true,
            None if self.pipeline.is_some() && self.started_at.elapsed() > Duration::from_secs(15) => {
                reason.get_or_insert("Sem imagem. Pode não haver gravação nesse horário.".into());
                if !failed && receiving {
                    problem = Problem::Decode;
                }
                failed = true
            }
            _ => {}
        }
        if failed && last.is_none() && self.hardware && problem == Problem::Decode {
            // O vídeo chegou e não virou imagem: pode ser a GPU. Tenta de novo pela CPU. Rede ou NVR
            // fora do ar não contam, senão todas as câmeras ficariam na CPU até reabrir o programa.
            log::write(&format!("{}: a placa de vídeo falhou, usando o processador | {detail}", self.url));
            self.hardware = false;
            self.launch();
            return;
        }
        if !failed && last.is_some_and(|t| t.elapsed() < Duration::from_secs(3)) {
            self.note(None);
        }
        if failed {
            if self.live {
                with_gate(&self.url, |g| g.failed(problem));
            }
            self.teardown();
            if !detail.is_empty() && self.problem != Some(problem) {
                log::write(&format!("{}: {detail}", self.url));
            }
            if self.live {
                self.note(Some(problem));
                self.shared.lock().unwrap().frame = None;
                self.retry_at = Some(Instant::now() + Duration::from_secs(3));
            } else {
                // Reprodução: não reinicia sozinha; mostra o motivo e para.
                self.wanted = false;
                self.shared.lock().unwrap().error = reason.or(Some("Reprodução interrompida.".into()));
            }
        }
    }

    /// Guarda o motivo e registra só quando ele muda: são várias tentativas por minuto.
    fn note(&mut self, p: Option<Problem>) {
        if self.problem == p {
            return;
        }
        match p {
            Some(p) => log::write(&format!("{}: {}", self.url, p.text())),
            None => {
                let secs = self.problem_at.elapsed().as_secs();
                log::write(&format!("{}: a imagem voltou depois de {} min {} s", self.url, secs / 60, secs % 60));
            }
        }
        if self.problem.is_none() {
            self.problem_at = Instant::now();
        }
        self.problem = p;
    }

    /// O que escrever sobre o vídeo; `None` se a imagem está chegando.
    pub fn notice(&self) -> Option<&'static str> {
        let fresh = self.shared.lock().unwrap().last_frame.is_some_and(|t| t.elapsed() < Duration::from_secs(3));
        (!self.wanted || !fresh).then(|| self.problem.map_or("Conectando...", Problem::text))
    }

    pub fn take_frame(&self) -> Option<Arc<Frame>> {
        self.shared.lock().unwrap().frame.take()
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.teardown();
    }
}

/// Conexão com o NVR, só com o vídeo (sem áudio nem metadados).
pub fn source(url: &str) -> Result<gst::Element, gst::glib::BoolError> {
    let src = gst::ElementFactory::make("rtspsrc")
        .property("location", url)
        .property_from_str("protocols", "tcp")
        .property("latency", 0u32)
        .property("drop-on-latency", false)
        .property("timeout", 5_000_000u64)
        .property("tcp-timeout", 8_000_000u64)
        .build()?;
    // Tipo dos pacotes de vídeo, informado pelo NVR (-1 = ainda não se sabe).
    let payload = Arc::new(AtomicI32::new(-1));
    let found = payload.clone();
    src.connect("select-stream", false, move |args| {
        let caps = args.get(2).and_then(|v| v.get::<gst::Caps>().ok());
        let st = caps.as_ref().and_then(|c| c.structure(0));
        let video = st.and_then(|s| s.get::<String>("media").ok()).is_none_or(|m| m == "video");
        if let (true, Some(pt)) = (video, st.and_then(|s| s.get::<i32>("payload").ok())) {
            found.store(pt, Ordering::Relaxed);
        }
        Some(video.to_value())
    });
    src.connect("new-manager", false, move |args| {
        let payload = payload.clone();
        args[1].get::<gst::Element>().ok()?.connect("new-jitterbuffer", false, move |args| {
            let pad = args[1].get::<gst::Element>().ok()?.static_pad("sink")?;
            let (payload, seq) = (payload.clone(), Mutex::new(None));
            pad.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
                let Some(gst::PadProbeData::Buffer(buf)) = &mut info.data else { return gst::PadProbeReturn::Ok };
                let Ok(mut map) = buf.make_mut().map_writable() else { return gst::PadProbeReturn::Ok };
                if renumber(&mut map, payload.load(Ordering::Relaxed), &mut seq.lock().unwrap()) {
                    gst::PadProbeReturn::Ok
                } else {
                    gst::PadProbeReturn::Drop
                }
            });
            None
        });
        None
    });
    Ok(src)
}

/// A Hikvision mistura no vídeo pacotes próprios, que o GStreamer descarta e depois conta como perdidos.
/// Ele espera por cada um até a hora em que deveria chegar, e em 2x, 4x ou 8x essa hora demora: a
/// imagem congelava. Por TCP nada se perde, então basta tirar esses pacotes (`false`) e numerar os
/// outros em sequência.
fn renumber(packet: &mut [u8], payload: i32, seq: &mut Option<u16>) -> bool {
    if packet.len() < 12 || payload < 0 {
        return true;
    }
    if (packet[1] & 0x7f) as i32 != payload {
        return false;
    }
    let n = seq.map_or(u16::from_be_bytes([packet[2], packet[3]]), |s: u16| s.wrapping_add(1));
    *seq = Some(n);
    packet[2..4].copy_from_slice(&n.to_be_bytes());
    true
}

/// Gravação: pede este trecho, nesta velocidade.
pub fn request_range(src: &gst::Element, range: String, speed: u32) {
    src.connect("before-send", false, move |args| {
        fix_play_request(&args[1], &range, speed);
        Some(true.to_value())
    });
}

pub fn codec(pad: &gst::Pad) -> String {
    pad.current_caps()
        .or_else(|| Some(pad.query_caps(None)))
        .and_then(|c| c.structure(0).and_then(|s| s.get::<String>("encoding-name").ok()))
        .unwrap_or_default()
}

/// Um único acesso à GPU para todas as câmeras: um por câmera gastava muita memória.
fn gpu_context() -> Option<&'static gst::Context> {
    static GPU: std::sync::OnceLock<Option<gst::Context>> = std::sync::OnceLock::new();
    GPU.get_or_init(|| {
        let p = gst::parse::launch("videotestsrc num-buffers=1 ! d3d11upload ! fakesink").ok()?;
        p.set_state(gst::State::Paused).ok()?;
        let bus = p.bus()?;
        let end = gst::ClockTime::from_seconds(3);
        let mut found = None;
        while let Some(m) = bus.timed_pop_filtered(end, &[gst::MessageType::HaveContext, gst::MessageType::AsyncDone, gst::MessageType::Error]) {
            match m.view() {
                gst::MessageView::HaveContext(c) if c.context().context_type() == "gst.d3d11.device.handle" => {
                    found = Some(c.context());
                    break;
                }
                gst::MessageView::HaveContext(_) => {}
                _ => break,
            }
        }
        let _ = p.set_state(gst::State::Null);
        found
    })
    .as_ref()
}

/// O erro veio da conexão com o NVR, e não da decodificação.
fn from_network(src: &gst::Object) -> bool {
    let mut cur = Some(src.clone());
    while let Some(o) = cur {
        if o.downcast_ref::<gst::Element>().and_then(|e| e.factory()).is_some_and(|f| f.name() == "rtspsrc") {
            return true;
        }
        cur = o.parent();
    }
    false
}

fn exists(name: &str) -> bool {
    gst::ElementFactory::find(name).is_some()
}

fn size_caps(hardware: bool, (w, h): (u32, u32)) -> String {
    let mem = if hardware { "(memory:D3D11Memory)" } else { "" };
    let size = if w > 0 { format!(",width={w},height={h}") } else { String::new() };
    format!("video/x-raw{mem},format=RGBA{size}")
}

/// Do pacote RTP até a imagem RGBA, para H.264 e H.265.
fn decode_chain(codec: &str, hardware: bool, size: (u32, u32)) -> Option<String> {
    let c = match codec {
        "H264" => "h264",
        "H265" => "h265",
        _ => return None,
    };
    let caps = size_caps(hardware, size);
    let decoder = if hardware {
        format!("d3d11{c}dec ! d3d11convert ! capsfilter name=size caps=\"{caps}\" ! d3d11download")
    } else {
        format!("avdec_{c} ! videoconvertscale ! capsfilter name=size caps=\"{caps}\"")
    };
    Some(format!("rtp{c}depay ! {c}parse ! queue ! {decoder}"))
}

/// O rtspsrc pede o trecho em "npt", que o NVR Hikvision não entende: ele começava do início do
/// arquivo gravado, e não do horário pedido. Troca pelo relógio absoluto e informa a velocidade.
fn fix_play_request(value: &gst::glib::Value, range: &str, speed: u32) {
    use gst::glib::translate::ToGlibPtr;
    use gstreamer_rtsp_sys as rtsp;
    use std::ffi::CString;
    let name = CString::new("Range").unwrap();
    let scale = CString::new("Scale").unwrap();
    let range = CString::new(format!("clock={range}")).unwrap();
    let speed_text = CString::new(format!("{speed}.0")).unwrap();
    // SAFETY: o sinal "before-send" entrega um GstRTSPMessage válido durante a chamada, e as
    // funções copiam os textos recebidos.
    unsafe {
        let msg = gst::glib::gobject_ffi::g_value_get_boxed(value.to_glib_none().0) as *mut rtsp::GstRTSPMessage;
        if msg.is_null() {
            return;
        }
        let mut old = std::ptr::null_mut();
        if rtsp::gst_rtsp_message_get_header_by_name(msg, name.as_ptr(), &mut old, 0) != rtsp::GST_RTSP_OK {
            return; // só o PLAY leva Range
        }
        rtsp::gst_rtsp_message_remove_header_by_name(msg, name.as_ptr(), -1);
        rtsp::gst_rtsp_message_add_header_by_name(msg, name.as_ptr(), range.as_ptr());
        if speed != 1 {
            rtsp::gst_rtsp_message_remove_header_by_name(msg, scale.as_ptr(), -1);
            rtsp::gst_rtsp_message_add_header_by_name(msg, scale.as_ptr(), speed_text.as_ptr());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconecta_depois_de_travar() {
        gst::init().unwrap();
        // Aceita a conexão e nunca responde: fica "conectando", sem erro.
        let nvr = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut s = Stream::new(format!("rtsp://{}/x", nvr.local_addr().unwrap()), Default::default());
        s.start();
        s.shared.lock().unwrap().last_frame = Instant::now().checked_sub(Duration::from_secs(20));
        s.tick();
        assert!(s.pipeline.is_none() && s.retry_at.is_some(), "sem quadro há 20 s: derruba e agenda");
        s.retry_at = Some(Instant::now());
        s.tick();
        s.tick();
        assert!(s.pipeline.is_some(), "a conexão nova precisa de tempo para abrir");
    }

    #[test]
    fn rede_fora_nao_tira_da_gpu() {
        gst::init().unwrap();
        let mut s = Stream::new("rtsp://127.0.0.1:1/x".into(), Default::default());
        s.hardware = true;
        s.start();
        let t0 = Instant::now();
        while s.retry_at.is_none() && t0.elapsed() < Duration::from_secs(10) {
            s.tick();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(s.retry_at.is_some() && s.hardware);
        assert_eq!(s.notice(), Some("Sem conexão com o NVR"));
    }

    #[test]
    fn tira_os_pacotes_da_hikvision_sem_deixar_falha_na_numeracao() {
        let packet = |pt: u8, seq: u16| {
            let mut p = vec![0x80, pt | 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 9];
            p[2..4].copy_from_slice(&seq.to_be_bytes());
            p
        };
        let mut seq = None;
        let mut out = vec![];
        for (pt, n) in [(96, 65534), (112, 65535), (96, 0), (96, 1), (112, 2), (96, 3)] {
            let mut p = packet(pt, n);
            if renumber(&mut p, 96, &mut seq) {
                assert_eq!(p[1], 96 | 0x80);
                out.push(u16::from_be_bytes([p[2], p[3]]));
            }
        }
        assert_eq!(out, [65534, 65535, 0, 1]);
        assert!(renumber(&mut packet(112, 1), -1, &mut None), "sem saber o tipo, não mexe");
    }

    #[test]
    fn separa_erro_de_rede_de_erro_de_decodificacao() {
        gst::init().unwrap();
        let rtsp = gst::ElementFactory::make("rtspsrc").build().unwrap();
        let inner = gst::ElementFactory::make("queue").build().unwrap();
        rtsp.downcast_ref::<gst::Bin>().unwrap().add(&inner).unwrap();
        let decoder = gst::ElementFactory::make("queue").build().unwrap();
        assert!(from_network(rtsp.upcast_ref()) && from_network(inner.upcast_ref()));
        assert!(!from_network(decoder.upcast_ref()));
    }
    #[test]
    fn senha_recusada_para_de_insistir() {
        use std::io::{Read, Write};
        gst::init().unwrap();
        let nvr = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("rtsp://u:errada@{}", nvr.local_addr().unwrap());
        // NVR de mentira: recusa toda senha.
        std::thread::spawn(move || {
            for mut c in nvr.incoming().flatten() {
                std::thread::spawn(move || {
                    let (mut buf, mut text) = ([0u8; 4096], String::new());
                    while let Ok(n @ 1..) = c.read(&mut buf) {
                        text.push_str(&String::from_utf8_lossy(&buf[..n]));
                        while let Some(end) = text.find("\r\n\r\n") {
                            let req: String = text.drain(..end + 4).collect();
                            let seq = req.lines().find_map(|l| l.strip_prefix("CSeq: ")).unwrap_or("1").to_string();
                            let auth = "WWW-Authenticate: Digest realm=\"nvr\", nonce=\"abc\"\r\n";
                            let _ = write!(c, "RTSP/1.0 401 Unauthorized\r\nCSeq: {seq}\r\n{auth}\r\n");
                        }
                    }
                });
            }
        });
        let mut a = Stream::new(format!("{base}/1"), Default::default());
        let mut b = Stream::new(format!("{base}/2"), Default::default());
        a.start();
        b.start();
        assert!(a.pipeline.is_some() && b.pipeline.is_none(), "a segunda espera a primeira");
        let t0 = Instant::now();
        while b.problem.is_none() && t0.elapsed() < Duration::from_secs(10) {
            a.tick();
            b.tick();
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!((a.problem, b.problem), (Some(Problem::Auth), Some(Problem::Auth)));
        assert!(b.pipeline.is_none() && matches!(with_gate(&a.url, |g| *g), Gate::Denied(_)));
    }
}
