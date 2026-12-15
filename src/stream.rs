use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub struct Frame {
    pub w: usize,
    pub h: usize,
    pub data: Vec<u8>,
}

#[derive(Default)]
struct Shared {
    frame: Option<Frame>,
    last_frame: Option<Instant>,
    error: Option<String>,
    first_pts: Option<u64>,
    last_pts: Option<u64>,
    /// Já chegou vídeo do NVR (mesmo que ainda não tenha virado imagem).
    receiving: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub enum State {
    Stopped,
    Connecting,
    Playing,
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
        // Por TCP nada se perde nem chega fora de ordem, e o NVR já envia no ritmo certo (inclusive
        // em 2x/4x). Esperar por "perdas" só atrasava: os pacotes próprios da Hikvision contavam como falha.
        let built = (|| -> Result<(gst::Pipeline, gst_app::AppSink), gst::glib::BoolError> {
            let pipeline = gst::Pipeline::new();
            let src = gst::ElementFactory::make("rtspsrc")
                .property("location", &self.url)
                .property_from_str("protocols", "tcp")
                .property("latency", 0u32)
                .property("drop-on-latency", false)
                .property("timeout", 5_000_000u64)
                .build()?;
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
                eprintln!("Não consegui montar o vídeo: {e}");
                self.retry_at = Some(Instant::now() + Duration::from_secs(5));
                return;
            }
        };
        let src = pipeline.children().into_iter().find(|c| c.factory().is_some_and(|f| f.name() == "rtspsrc")).unwrap();
        // Pede só o vídeo ao NVR (sem áudio nem metadados).
        src.connect("select-stream", false, |args| {
            let video = args
                .get(2)
                .and_then(|v| v.get::<gst::Caps>().ok())
                .and_then(|c| c.structure(0).and_then(|s| s.get::<String>("media").ok()))
                .map_or(true, |m| m == "video");
            Some(video.to_value())
        });
        if let Some((range, speed)) = self.play_headers.clone() {
            src.connect("before-send", false, move |args| {
                fix_play_request(&args[1], &range, speed);
                Some(true.to_value())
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
            let codec = pad
                .current_caps()
                .or_else(|| Some(pad.query_caps(None)))
                .and_then(|c| c.structure(0).and_then(|s| s.get::<String>("encoding-name").ok()))
                .unwrap_or_default();
            let busy = sink.static_pad("sink").map_or(true, |p| p.is_linked());
            let chain = if busy { None } else { decode_chain(&codec, hardware, *size.lock().unwrap()) };
            let desc = chain.clone().unwrap_or_else(|| "fakesink sync=false async=false".into());
            let Ok(bin) = gst::parse::bin_from_description(&desc, true) else {
                eprintln!("Cadeia de vídeo inválida: {desc}");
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
                        s.frame = Some(Frame { w, h, data: map[..w * h * 4].to_vec() });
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
        let mut decoder_failed = false;
        let mut reason: Option<String> = None;
        if let Some(p) = &self.pipeline {
            if let Some(bus) = p.bus() {
                while let Some(msg) = bus.pop() {
                    match msg.view() {
                        gst::MessageView::Error(e) => {
                            eprintln!(
                                "[{}] erro: {} | origem: {} | detalhe: {}",
                                self.safe_url(),
                                e.error(),
                                e.src().map(|s| s.path_string().to_string()).unwrap_or_default(),
                                e.debug().map(|d| d.to_string()).unwrap_or_default()
                            );
                            decoder_failed |= e.src().is_some_and(|s| !from_network(s));
                            reason = Some(e.error().to_string());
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
            eprintln!("[{}] sem imagem em 5 s; pedindo de novo", self.safe_url());
            self.asked_again = true;
            self.launch();
            return;
        }
        match last {
            Some(t) if self.live && t.elapsed() > Duration::from_secs(8) => failed = true,
            None if self.pipeline.is_some() && self.started_at.elapsed() > Duration::from_secs(15) => {
                reason.get_or_insert("Sem imagem. Pode não haver gravação nesse horário.".into());
                decoder_failed = receiving;
                failed = true
            }
            _ => {}
        }
        if failed && last.is_none() && self.hardware && decoder_failed {
            // O vídeo chegou e não virou imagem: pode ser a GPU. Tenta de novo pela CPU. Rede ou NVR
            // fora do ar não contam, senão todas as câmeras ficariam na CPU até reabrir o programa.
            self.hardware = false;
            self.launch();
            return;
        }
        if failed {
            self.teardown();
            if self.live {
                self.shared.lock().unwrap().frame = None;
                self.retry_at = Some(Instant::now() + Duration::from_secs(3));
            } else {
                // Reprodução: não reinicia sozinha; mostra o motivo e para.
                self.wanted = false;
                self.shared.lock().unwrap().error = reason.or(Some("Reprodução interrompida.".into()));
            }
        }
    }

    pub fn state(&self) -> State {
        if !self.wanted {
            State::Stopped
        } else if self.shared.lock().unwrap().last_frame.map_or(false, |t| t.elapsed() < Duration::from_secs(3)) {
            State::Playing
        } else {
            State::Connecting
        }
    }

    pub fn take_frame(&self) -> Option<Frame> {
        self.shared.lock().unwrap().frame.take()
    }

    fn safe_url(&self) -> String {
        // Esconde usuário:senha dos logs.
        match (self.url.find("://"), self.url.rfind('@')) {
            (Some(i), Some(j)) if j > i => format!("{}***{}", &self.url[..i + 3], &self.url[j..]),
            _ => self.url.clone(),
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.teardown();
    }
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
}
