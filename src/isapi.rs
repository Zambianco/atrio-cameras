//! Consulta à API ISAPI do NVR/câmera Hikvision (autenticação Digest) para listar os canais.

use chrono::{NaiveDate, NaiveDateTime};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub enum ListError {
    /// Não conseguiu conectar (IP errado, NVR desligado, porta HTTP fechada).
    Unreachable(String),
    /// Usuário ou senha recusados.
    Auth,
    /// Conectou e autenticou, mas o equipamento não deixou/soube listar (permissão ou modelo).
    NotSupported(String),
}

impl ListError {
    pub fn message(&self) -> String {
        match self {
            ListError::Unreachable(e) => format!("Não consegui conectar no NVR: {e}"),
            ListError::Auth => "Usuário ou senha incorretos.".into(),
            ListError::NotSupported(e) => format!("O NVR não listou os canais ({e})."),
        }
    }
}

/// Retorna (canal, nome) de cada câmera cadastrada no NVR.
pub fn list_channels(host: &str, http_port: u16, user: &str, pass: &str) -> Result<Vec<(u32, String)>, ListError> {
    // NVR (câmeras IP) e DVR (analógico) usam rotas diferentes.
    let routes = [
        ("/ISAPI/ContentMgmt/InputProxy/channels", "InputProxyChannel"),
        ("/ISAPI/System/Video/inputs/channels", "VideoInputChannel"),
    ];
    let mut last = ListError::NotSupported("sem resposta".into());
    for (path, tag) in routes {
        match get(host, http_port, user, pass, path) {
            Ok(xml) => {
                let list = parse_channels(&xml, tag);
                if !list.is_empty() {
                    return Ok(list);
                }
                last = ListError::NotSupported("lista vazia".into());
            }
            Err(ListError::NotSupported(e)) => last = ListError::NotSupported(e),
            Err(e) => return Err(e), // sem conexão ou senha errada: não adianta tentar outra rota
        }
    }
    Err(last)
}

fn get(host: &str, port: u16, user: &str, pass: &str, path: &str) -> Result<String, ListError> {
    request("GET", host, port, user, pass, path, None)
}

fn request(
    method: &str,
    host: &str,
    port: u16,
    user: &str,
    pass: &str,
    path: &str,
    body: Option<&str>,
) -> Result<String, ListError> {
    let url = format!("http://{host}:{port}{path}");
    let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(10)).build();
    let send = |auth: Option<&str>| {
        let mut r = agent.request(method, &url);
        if let Some(a) = auth {
            r = r.set("Authorization", a);
        }
        match body {
            Some(b) => r.set("Content-Type", "application/xml").send_string(b),
            None => r.call(),
        }
    };
    let text = |r: ureq::Response| r.into_string().map_err(|e| ListError::NotSupported(e.to_string()));
    match send(None) {
        Ok(r) => text(r),
        Err(ureq::Error::Status(401, r)) => {
            let challenge = r
                .all("WWW-Authenticate")
                .into_iter()
                .find(|h| h.trim_start().to_ascii_lowercase().starts_with("digest"))
                .ok_or(ListError::NotSupported("autenticação não suportada".into()))?
                .to_string();
            match send(Some(&digest_header(&challenge, user, pass, method, path))) {
                Ok(r) => text(r),
                Err(ureq::Error::Status(401, _)) => Err(ListError::Auth),
                Err(ureq::Error::Status(c, _)) => Err(ListError::NotSupported(format!("HTTP {c}"))),
                Err(e) => Err(ListError::Unreachable(e.to_string())),
            }
        }
        Err(ureq::Error::Status(c, _)) => Err(ListError::NotSupported(format!("HTTP {c}"))),
        Err(e) => Err(ListError::Unreachable(e.to_string())),
    }
}

/// Onde e como acessar as gravações de uma câmera.
#[derive(Clone)]
pub struct Target {
    pub host: String,
    pub user: String,
    pub pass: String,
    pub channel: u32,
}

/// Trechos gravados no dia: (início, fim) em segundos a partir da meia-noite, no horário do NVR.
pub fn recordings(t: &Target, day: NaiveDate) -> Result<Vec<(f32, f32)>, ListError> {
    let midnight = day.and_hms_opt(0, 0, 0).unwrap();
    let secs = |s: &str| -> Option<f32> {
        let n = NaiveDateTime::parse_from_str(s.get(..19)?, "%Y-%m-%dT%H:%M:%S").ok()?;
        Some(((n - midnight).num_seconds() as f32).clamp(0.0, 86_400.0))
    };
    let mut out: Vec<(f32, f32)> = Vec::new();
    let mut pos = 0usize;
    // O NVR devolve em páginas.
    for _ in 0..60 {
        let body = format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?><CMSearchDescription>\
             <searchID>C5954E50-5D4A-4E0A-9A1B-{:012X}</searchID>\
             <trackList><trackID>{}01</trackID></trackList>\
             <timeSpanList><timeSpan><startTime>{d}T00:00:00Z</startTime><endTime>{d}T23:59:59Z</endTime></timeSpan></timeSpanList>\
             <maxResults>40</maxResults><searchResultPostion>{pos}</searchResultPostion>\
             <metadataList><metadataDescriptor>//recordType.meta.std-cgi.com</metadataDescriptor></metadataList>\
             </CMSearchDescription>",
            t.channel,
            t.channel,
            d = day.format("%Y-%m-%d")
        );
        let xml = request("POST", &t.host, 80, &t.user, &t.pass, "/ISAPI/ContentMgmt/search", Some(&body))?;
        let items = blocks(&xml, "searchMatchItem");
        for it in &items {
            if let (Some(a), Some(b)) = (
                tag_text(it, "startTime").and_then(|s| secs(&s)),
                tag_text(it, "endTime").and_then(|s| secs(&s)),
            ) {
                if b > a {
                    out.push((a, b));
                }
            }
        }
        pos += items.len();
        if items.is_empty() || tag_text(&xml, "responseStatusStrg").as_deref() != Some("MORE") {
            break;
        }
    }
    // Junta trechos encostados (o NVR corta a gravação em arquivos).
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut merged: Vec<(f32, f32)> = Vec::new();
    for (a, b) in out {
        match merged.last_mut() {
            Some(l) if a <= l.1 + 2.0 => l.1 = l.1.max(b),
            _ => merged.push((a, b)),
        }
    }
    Ok(merged)
}

/// Dias do mês que têm gravação.
pub fn recorded_days(t: &Target, year: i32, month: u32) -> Result<Vec<u32>, ListError> {
    let path = format!("/ISAPI/ContentMgmt/record/tracks/{}01/dailyDistribution", t.channel);
    let body = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?><trackDailyParam><year>{year}</year><monthOfYear>{month}</monthOfYear></trackDailyParam>"
    );
    let xml = request("POST", &t.host, 80, &t.user, &t.pass, &path, Some(&body))?;
    Ok(blocks(&xml, "day")
        .iter()
        .filter(|d| tag_text(d, "record").as_deref() == Some("true"))
        .filter_map(|d| tag_text(d, "dayOfMonth")?.parse().ok())
        .collect())
}

fn param(challenge: &str, key: &str) -> Option<String> {
    let lower = challenge.to_ascii_lowercase();
    let pat = format!("{key}=");
    let mut from = 0;
    while let Some(i) = lower[from..].find(&pat) {
        let at = from + i;
        // precisa ser início de parâmetro (depois de espaço ou vírgula)
        let ok = at == 0 || matches!(lower.as_bytes()[at - 1], b' ' | b',');
        if ok {
            let rest = &challenge[at + pat.len()..];
            return Some(if let Some(r) = rest.strip_prefix('"') {
                r.split('"').next().unwrap_or("").to_string()
            } else {
                rest.split(',').next().unwrap_or("").trim().to_string()
            });
        }
        from = at + pat.len();
    }
    None
}

fn md5hex(s: &str) -> String {
    format!("{:x}", md5::compute(s.as_bytes()))
}

fn digest_header(challenge: &str, user: &str, pass: &str, method: &str, uri: &str) -> String {
    let realm = param(challenge, "realm").unwrap_or_default();
    let nonce = param(challenge, "nonce").unwrap_or_default();
    let opaque = param(challenge, "opaque");
    let qop = param(challenge, "qop").map(|q| if q.contains("auth") { "auth".to_string() } else { q });
    let cnonce = format!("{:016x}", SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(1));
    let nc = "00000001";
    let ha1 = md5hex(&format!("{user}:{realm}:{pass}"));
    let ha2 = md5hex(&format!("{method}:{uri}"));
    let response = match &qop {
        Some(q) => md5hex(&format!("{ha1}:{nonce}:{nc}:{cnonce}:{q}:{ha2}")),
        None => md5hex(&format!("{ha1}:{nonce}:{ha2}")),
    };
    let mut h = format!(
        "Digest username=\"{user}\", realm=\"{realm}\", nonce=\"{nonce}\", uri=\"{uri}\", response=\"{response}\""
    );
    if let Some(q) = qop {
        h.push_str(&format!(", qop={q}, nc={nc}, cnonce=\"{cnonce}\""));
    }
    if let Some(o) = opaque {
        h.push_str(&format!(", opaque=\"{o}\""));
    }
    h
}

fn tag_text(block: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let s = block.find(&open)? + open.len();
    let e = block[s..].find(&format!("</{tag}>"))? + s;
    Some(unescape(block[s..e].trim()))
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// Conteúdo de cada <tag>...</tag> (sem confundir com tags que só começam igual).
fn blocks<'a>(xml: &'a str, tag: &str) -> Vec<&'a str> {
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some(i) = xml[pos..].find(&open) {
        let start = pos + i;
        let after = start + open.len();
        if !matches!(xml.as_bytes().get(after), Some(b'>') | Some(b' ')) {
            pos = after;
            continue;
        }
        let end = xml[start..].find(&close).map(|e| start + e).unwrap_or(xml.len());
        out.push(&xml[start..end]);
        pos = end.max(after);
    }
    out
}

fn parse_channels(xml: &str, block: &str) -> Vec<(u32, String)> {
    blocks(xml, block)
        .into_iter()
        .filter_map(|b| {
            let id = tag_text(b, "id")?.parse::<u32>().ok()?;
            let name = tag_text(b, "name").filter(|n| !n.is_empty()).unwrap_or_else(|| format!("Câmera {id}"));
            Some((id, name))
        })
        .collect()
}
