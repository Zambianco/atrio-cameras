//! Testes pela linha de comando, sem abrir a janela.

use std::time::Duration;

use chrono::{Datelike, Duration as ChronoDuration, Local, NaiveDateTime};
use eframe::egui;

use crate::stream::Stream;
use crate::{isapi, load_config};

/// Modo de diagnóstico: `cameras.exe --teste 3 [--sub]` abre a câmera 3 (stream principal)
/// por 15 segundos sem janela e conta os quadros recebidos.
pub fn run(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let i = args.iter().position(|a| a == "--teste").unwrap();
    let n: usize = args.get(i + 1).and_then(|s| s.parse().ok()).unwrap_or(1);
    let sub = args.iter().any(|a| a == "--sub");
    let cfg = load_config().ok_or("Nenhuma configuração encontrada.")?;
    let cams = cfg.cameras();
    let cam = cams.get(n.wrapping_sub(1)).ok_or("Câmera fora da lista.")?;
    if args.iter().any(|a| a == "--gravacoes") {
        let now = Local::now().naive_local();
        println!("Agora: {now}");
        match isapi::recorded_days(&cam.target, now.year(), now.month()) {
            Ok(d) => println!("Dias com gravação: {d:?}"),
            Err(e) => println!("Dias: {}", e.message()),
        }
        for back in 0..2 {
            let day = now.date() - ChronoDuration::days(back);
            match isapi::recordings(&cam.target, day) {
                Ok(r) => println!("{day}: {} trechos {:?}", r.len(), r.iter().map(|(a, b)| (a / 3600.0, b / 3600.0)).collect::<Vec<_>>()),
                Err(e) => println!("{day}: {}", e.message()),
            }
        }
        return Ok(());
    }
    if let Some(i) = args.iter().position(|a| a == "--exportar") {
        // --exportar 2026-01-31T14:35:00 <segundos> <arquivo.mp4> [velocidade]
        let at = NaiveDateTime::parse_from_str(&args[i + 1], "%Y-%m-%dT%H:%M:%S")?;
        let speed = args.get(i + 4).and_then(|s| s.parse().ok()).unwrap_or(crate::export::SPEED);
        let t0 = std::time::Instant::now();
        let file = std::path::Path::new(&args[i + 3]);
        let r = crate::export::clip(&cam.playback_base, at, args[i + 2].parse()?, speed, file, &Default::default(), &|_| {});
        println!("{r:?} em {:.1}s", t0.elapsed().as_secs_f32());
        return Ok(());
    }
    if let Some(i) = args.iter().position(|a| a == "--gravado") {
        // Confere se o horário pedido bate com o relógio impresso na imagem: salva um quadro cru (RGBA).
        let at = NaiveDateTime::parse_from_str(&args[i + 1], "%Y-%m-%dT%H:%M:%S")?;
        let speed: u32 = args.get(i + 3).and_then(|s| s.parse().ok()).unwrap_or(1);
        let (a, b) = (at.format("%Y%m%dT%H%M%SZ"), (at + ChronoDuration::hours(1)).format("%Y%m%dT%H%M%SZ"));
        let url = format!("{}?starttime={a}&endtime={b}", cam.playback_base);
        let mut s = Stream::new_playback(url, format!("{a}-{b}"), speed, egui::Context::default());
        s.start();
        let t0 = std::time::Instant::now();
        let (mut n, mut last) = (0, None);
        while t0.elapsed() < Duration::from_secs(14) {
            s.tick();
            if let Some(f) = s.take_frame() {
                if n == 0 {
                    println!("Primeiro quadro em {:.1}s {}x{}", t0.elapsed().as_secs_f32(), f.w, f.h);
                    std::fs::write(format!("{}.a", args[i + 2]), &f.data)?;
                }
                n += 1;
                last = Some(f);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        if let Some(f) = last {
            std::fs::write(format!("{}.b", args[i + 2]), &f.data)?;
        }
        println!("{n} quadros em {:.1}s", t0.elapsed().as_secs_f32());
        println!("posição: {:?} erro: {:?}", s.elapsed(), s.error());
        return Ok(());
    }
    let url = if sub { cam.url_sub.clone() } else { cam.url_main.clone() };
    println!("Testando '{}' ({}) por 15 s...", cam.name, if sub { "sub" } else { "principal" });
    let mut s = Stream::new(url, egui::Context::default());
    s.start();
    let mut frames = 0u32;
    let t0 = std::time::Instant::now();
    while t0.elapsed() < Duration::from_secs(15) {
        s.tick();
        if let Some(f) = s.take_frame() {
            if frames == 0 {
                println!("Imagem {}x{}", f.w, f.h);
            }
            frames += 1;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    println!("Quadros recebidos: {frames}");
    Ok(())
}
