//! Só para desenvolvimento (`--features roteiro`): executa cliques e teclas de um arquivo e salva
//! fotos da própria janela, sem mexer no mouse do usuário. Linhas: `<segundos> <comando> <args>`.

use std::time::Instant;

use eframe::egui::{self, pos2, vec2, Event, Key, Modifiers, PointerButton, Pos2};

pub struct Roteiro {
    steps: Vec<(f32, Vec<String>)>,
    next: usize,
    start: Option<Instant>,
    pos: Pos2,
    photo: Option<String>,
}

impl Roteiro {
    pub fn load() -> Self {
        let text = std::env::var("ROTEIRO").ok().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
        let steps = text
            .lines()
            .filter_map(|l| {
                let mut w = l.split_whitespace().map(String::from);
                Some((w.next()?.parse().ok()?, w.collect()))
            })
            .collect();
        Roteiro { steps, next: 0, start: None, pos: Pos2::ZERO, photo: None }
    }

    pub fn hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        ctx.request_repaint();
        for e in &raw.events {
            if let (Event::Screenshot { image, .. }, Some(path)) = (e, &self.photo) {
                let data: Vec<u8> = image.pixels.iter().flat_map(|c| c.to_array()).collect();
                let _ = std::fs::write(path, data);
                println!("foto {path} {} {}", image.size[0], image.size[1]);
                self.photo = None;
                break;
            }
        }
        // O mouse de verdade não interfere no roteiro.
        raw.events.retain(|e| matches!(e, Event::Screenshot { .. }));
        raw.focused = true;
        let t = self.start.get_or_insert_with(Instant::now).elapsed().as_secs_f32();
        let Some((at, cmd)) = self.steps.get(self.next) else { return };
        if t < *at {
            return;
        }
        self.next += 1; // um comando por quadro
        let num = |i: usize| cmd.get(i).and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.0);
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        match cmd[0].as_str() {
            "mover" => {
                self.pos = pos2(num(1), num(2));
                raw.events.push(Event::PointerMoved(self.pos));
            }
            "aperta" => raw.events.push(button(self.pos, true)),
            "solta" => raw.events.push(button(self.pos, false)),
            "rodinha" => raw.events.push(Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0.0, num(1)),
                modifiers: Modifiers::NONE,
            }),
            "texto" => raw.events.push(Event::Text(cmd[1].clone())),
            "tecla" => {
                let key = Key::from_name(&cmd[1]).expect("tecla");
                for pressed in [true, false] {
                    let (physical_key, repeat, modifiers) = (None, false, Modifiers::NONE);
                    raw.events.push(Event::Key { key, physical_key, pressed, repeat, modifiers });
                }
            }
            "foto" => {
                self.photo = Some(cmd[1].clone());
                ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
            }
            "fim" => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            other => panic!("comando desconhecido: {other}"),
        }
    }
}
