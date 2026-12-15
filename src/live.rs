//! Tela ao vivo: visões (abas), mosaico, modo organizar e câmera ampliada.

use std::time::{Duration, Instant};

use eframe::egui::{self, pos2, vec2, Align2, Color32, FontId, Key, Pos2, Rect, RichText, Sense, Stroke, StrokeKind};

use crate::config::Config;
use crate::layout::{Item, ViewCfg, MAX_GRID};
use crate::pin::{self, Answer, Goal, Prompt};
use crate::stream::Stream;
use crate::theme::{self, Icon, PanZoom};
use crate::{App, Zoom};

/// Modo organizar. Guarda como estava, para o "Cancelar".
pub struct Edit {
    backup: Config,
    drag: Option<Drag>,
    last_flip: Instant,
    confirm_delete: bool,
    msg: String,
    /// Organização ao abrir, a atual e as anteriores (para o "Desfazer").
    start: Arrangement,
    now: Arrangement,
    undo: Vec<Arrangement>,
    /// Tamanho da área do mosaico, para o "Distribuir".
    area: egui::Vec2,
}

/// Só a posição das câmeras: nome e PIN da visão ficam fora do "Desfazer".
#[derive(Clone, PartialEq)]
struct Arrangement {
    order: Vec<String>,
    /// Colunas, linhas e câmeras da visão (None em "Todas").
    grid: Option<(usize, usize, Vec<Item>)>,
}

#[derive(Clone, Copy)]
struct Drag {
    cam: usize,
    /// Em que quadrado da própria câmera ela foi pega (para as que ocupam 2x2 ou mais).
    grab: (usize, usize),
}

/// Onde cada câmera está desenhada nesta tela.
struct Slots {
    cams: Vec<(usize, Rect)>,
    empty: Vec<Rect>,
}

impl Slots {
    /// Número da posição na tela, em ordem de leitura (1 = canto de cima, à esquerda). É do lugar, não
    /// da câmera: os espaços vazios também contam.
    fn number(&self, r: Rect) -> usize {
        let before = |o: &Rect| o.min.y < r.min.y || (o.min.y == r.min.y && o.min.x < r.min.x);
        1 + self.cams.iter().map(|(_, o)| o).chain(&self.empty).filter(|o| before(o)).count()
    }
}

enum TileAction {
    Open(usize),
    Recording(usize),
    Remove(usize),
    Resize(usize, usize),
}

/// Número de colunas que dá a maior imagem 16:9 para `n` câmeras.
fn best_cols(n: usize, w: f32, h: f32) -> usize {
    let mut best = (1, 0.0f32);
    for cols in 1..=n.max(1) {
        let cell = Rect::from_min_size(Pos2::ZERO, vec2(w / cols as f32, h / n.div_ceil(cols) as f32));
        let area = theme::fit(cell).area();
        if area > best.1 + 0.5 {
            best = (cols, area);
        }
    }
    best.0
}

fn cell_rect(area: Rect, cols: usize, rows: usize, x: usize, y: usize, size: usize) -> Rect {
    let c = vec2(area.width() / cols as f32, area.height() / rows as f32);
    Rect::from_min_size(area.min + vec2(x as f32 * c.x, y as f32 * c.y), c * size as f32).shrink(1.0)
}

impl App {
    fn current_view(&self) -> Option<&ViewCfg> {
        self.cfg.view.checked_sub(1).and_then(|i| self.cfg.views.get(i))
    }

    fn cam_index(&self, key: &str) -> Option<usize> {
        self.cameras.iter().position(|c| c.key == key)
    }

    pub fn pages(&self) -> usize {
        match (self.current_view(), self.cfg.per_page) {
            (Some(_), _) | (_, 0) => 1,
            (None, per) => self.tiles.len().div_ceil(per).max(1),
        }
    }

    /// Câmeras que aparecem nesta tela, na ordem de leitura.
    pub fn shown(&self) -> Vec<usize> {
        match self.current_view() {
            Some(v) => {
                let mut items: Vec<_> = v.items.iter().collect();
                items.sort_by_key(|i| (i.y, i.x));
                items.iter().filter_map(|i| self.cam_index(&i.camera)).collect()
            }
            None => {
                let n = self.tiles.len();
                let per = if self.cfg.per_page == 0 { n } else { self.cfg.per_page };
                let a = (self.page * per).min(n);
                (a..(a + per).min(n)).collect()
            }
        }
    }

    fn slots(&self, area: Rect) -> Slots {
        let mut s = Slots { cams: vec![], empty: vec![] };
        match self.current_view() {
            Some(v) => {
                for i in &v.items {
                    if let Some(c) = self.cam_index(&i.camera) {
                        s.cams.push((c, cell_rect(area, v.cols, v.rows, i.x, i.y, i.size)));
                    }
                }
                for y in 0..v.rows {
                    for x in 0..v.cols {
                        let r = cell_rect(area, v.cols, v.rows, x, y, 1);
                        if !s.cams.iter().any(|(_, c)| c.contains(r.center())) {
                            s.empty.push(r);
                        }
                    }
                }
            }
            None => {
                let shown = self.shown();
                // Na última página, mantém o tamanho das outras.
                let n = if self.cfg.per_page == 0 { shown.len() } else { self.cfg.per_page }.max(1);
                let cols = best_cols(n, area.width(), area.height());
                let rows = n.div_ceil(cols);
                for i in 0..cols * rows {
                    let r = cell_rect(area, cols, rows, i % cols, i / cols, 1);
                    match shown.get(i) {
                        Some(&c) => s.cams.push((c, r)),
                        None => s.empty.push(r),
                    }
                }
            }
        }
        s
    }

    fn save(&self) {
        if let Err(e) = self.cfg.save() {
            crate::log::write(&format!("não consegui salvar a configuração: {e}"));
        }
    }

    fn select_view(&mut self, view: usize) {
        self.cfg.view = view;
        self.page = 0;
        self.save();
    }

    fn swap_cameras(&mut self, a: usize, b: usize) {
        self.cfg.cameras.swap(a, b);
        self.cameras.swap(a, b);
        self.tiles.swap(a, b);
    }

    // ───────────── organizar ─────────────

    fn start_edit(&mut self) {
        let start = self.arrangement();
        self.edit = Some(Edit {
            backup: self.cfg.clone(),
            drag: None,
            last_flip: Instant::now(),
            confirm_delete: false,
            msg: String::new(),
            now: start.clone(),
            start,
            undo: vec![],
            area: vec2(16.0, 9.0),
        });
    }

    /// PIN da visão aberta, se ela estiver travada. "Todas" nunca tem PIN.
    fn lock(&self) -> Option<&String> {
        self.current_view()?.pin.as_ref()
    }

    fn ask_pin(&mut self, goal: Goal) {
        self.pin = self.current_view().map(|v| Prompt::new(goal, &v.name, self.cfg.admin.clone()));
    }

    fn pin_ui(&mut self, ctx: &egui::Context) {
        let Some(p) = &mut self.pin else { return };
        let new_pin = match p.ui(ctx) {
            Answer::Stay => return,
            Answer::Cancel => {
                self.pin = None;
                return;
            }
            Answer::Granted | Answer::Recovered => {
                self.pin = None;
                self.start_edit();
                return;
            }
            Answer::NewPin(text) => Some(pin::seal(&text)),
            Answer::Remove => None,
        };
        self.pin = None;
        if let Some(i) = self.cfg.view.checked_sub(1) {
            self.cfg.views[i].pin = new_pin;
        }
    }

    fn free_name(&self, names: impl Iterator<Item = String>) -> String {
        names.into_iter().find(|n| self.cfg.views.iter().all(|v| v.name != *n)).unwrap_or_default()
    }

    fn new_view(&mut self) {
        let name = self.free_name((1..).map(|n| format!("Visão {n}")));
        self.edit_new(ViewCfg::new(name));
    }

    /// Cópia sem PIN da visão aberta, já pronta para organizar. A original não muda.
    fn duplicate_view(&mut self) {
        let view = match self.current_view() {
            Some(v) => {
                let copies = (1..).map(|n| if n == 1 { format!("{} (cópia)", v.name) } else { format!("{} (cópia {n})", v.name) });
                ViewCfg { name: self.free_name(copies), pin: None, ..v.clone() }
            }
            None => {
                let name = self.free_name((1..).map(|n| format!("Visão {n}")));
                ViewCfg::with_cameras(name, self.cameras.iter().map(|c| c.key.as_str()))
            }
        };
        self.edit_new(view);
    }

    fn edit_new(&mut self, view: ViewCfg) {
        self.start_edit();
        self.cfg.views.push(view);
        self.cfg.view = self.cfg.views.len();
        self.page = 0;
    }

    fn finish_edit(&mut self, keep: bool) {
        let Some(e) = self.edit.take() else { return };
        if keep {
            for v in &mut self.cfg.views {
                if v.name.trim().is_empty() {
                    v.name = "Sem nome".into();
                }
            }
        } else {
            let old = e.backup;
            self.restore_order(&old.cameras.iter().map(|c| c.key()).collect::<Vec<_>>());
            self.cfg.views = old.views;
            self.cfg.view = old.view;
        }
        self.save();
    }

    fn edit_bar(&mut self, ui: &mut egui::Ui) {
        let (mut done, mut cancel, mut delete) = (false, false, false);
        let cur = self.cfg.view;
        ui.horizontal(|ui| {
            let Some(edit) = self.edit.as_mut() else { return };
            match cur.checked_sub(1).and_then(|i| self.cfg.views.get_mut(i)) {
                Some(v) => {
                    ui.colored_label(theme::MUTED, "Nome");
                    let name = egui::TextEdit::singleline(&mut v.name).desired_width(150.0);
                    ui.add(name.margin(egui::Margin::symmetric(8, 7)));
                    ui.separator();
                    let cols = theme::stepper(ui, "Colunas", v.cols, 1..=MAX_GRID);
                    let rows = theme::stepper(ui, "Linhas", v.rows, 1..=MAX_GRID.max(v.rows));
                    if cols.is_some() || rows.is_some() {
                        let ok = v.set_grid(cols.unwrap_or(v.cols), rows.unwrap_or(v.rows));
                        edit.msg = if ok { String::new() } else { "Não cabe: tire ou diminua alguma câmera.".into() };
                    }
                    ui.separator();
                    if edit.confirm_delete {
                        delete = ui.button(RichText::new("Confirmar exclusão").color(theme::DANGER)).clicked();
                    } else if ui.button("Excluir visão").clicked() {
                        edit.confirm_delete = true;
                    }
                }
                None => {
                    ui.label(RichText::new("Organizando").strong());
                    ui.colored_label(theme::MUTED, "Arraste uma câmera sobre outra para trocar as duas de lugar.");
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                done = theme::primary(ui, "Concluir").clicked();
                cancel = ui.button("Cancelar").clicked();
            });
        });
        ui.horizontal(|ui| self.edit_tools(ui));
        if delete {
            self.cfg.views.remove(cur - 1);
            self.cfg.view = 0;
            self.finish_edit(true);
        } else if done || cancel {
            self.finish_edit(done);
        }
    }

    /// Segunda linha do modo organizar: distribuir, desfazer, voltar ao original e PIN.
    fn edit_tools(&mut self, ui: &mut egui::Ui) {
        let view = self.cfg.view.checked_sub(1);
        let original = self.original();
        let Some(edit) = &self.edit else { return };
        if let Some(i) = view {
            let empty = self.cfg.views[i].items.is_empty();
            let tip = if empty {
                "Pôr todas as câmeras nesta visão, já arrumadas"
            } else {
                "Arrumar sozinho as câmeras desta visão, ocupando a tela toda"
            };
            if theme::button(ui, Icon::Grid, "Distribuir").on_hover_text(tip).clicked() {
                let size = edit.area;
                let v = &mut self.cfg.views[i];
                if empty {
                    for c in &self.cameras {
                        v.add(&c.key);
                    }
                }
                v.distribute(size.x, size.y);
                self.clear_msg();
            }
        }
        let can_undo = self.edit.as_ref().is_some_and(|e| !e.undo.is_empty());
        let undo = ui.add_enabled_ui(can_undo, |ui| theme::button(ui, Icon::Undo, "Desfazer")).inner;
        if undo.on_hover_text("Desfazer a última mudança (Ctrl+Z)").clicked() {
            self.undo();
        }
        let tip = match view {
            Some(_) => "Deixar as câmeras como estavam ao abrir Organizar",
            None => "Voltar à ordem dos canais do NVR",
        };
        let changed = self.arrangement() != original;
        let reset = ui.add_enabled(changed, egui::Button::new("Voltar ao original"));
        if reset.on_hover_text(tip).clicked() {
            self.arrange(&original);
            self.clear_msg();
        }
        if view.is_some() {
            let locked = self.lock().is_some();
            let (label, tip) = if locked {
                ("Trocar PIN", "Trocar ou tirar o PIN desta visão")
            } else {
                ("PIN", "Travar: só quem souber o PIN poderá organizar esta visão")
            };
            if theme::button(ui, Icon::Lock, label).on_hover_text(tip).clicked() {
                self.ask_pin(Goal::Change { exists: locked });
            }
        }
        if let Some(e) = &self.edit {
            ui.colored_label(theme::DANGER, &e.msg);
        }
    }

    fn clear_msg(&mut self) {
        if let Some(e) = &mut self.edit {
            e.msg.clear();
        }
    }

    // ───────────── desfazer ─────────────

    fn arrangement(&self) -> Arrangement {
        Arrangement {
            order: self.cameras.iter().map(|c| c.key.clone()).collect(),
            grid: self.current_view().map(|v| (v.cols, v.rows, v.items.clone())),
        }
    }

    fn arrange(&mut self, a: &Arrangement) {
        self.restore_order(&a.order);
        if let (Some((cols, rows, items)), Some(i)) = (&a.grid, self.cfg.view.checked_sub(1)) {
            let v = &mut self.cfg.views[i];
            (v.cols, v.rows, v.items) = (*cols, *rows, items.clone());
        }
    }

    fn restore_order(&mut self, keys: &[String]) {
        for (i, key) in keys.iter().enumerate() {
            if let Some(j) = self.cam_index(key) {
                self.swap_cameras(i, j);
            }
        }
    }

    /// Numa visão, como ela estava ao abrir Organizar. Em "Todas", a ordem dos canais do NVR.
    fn original(&self) -> Arrangement {
        match &self.edit {
            Some(e) if self.cfg.view > 0 => e.start.clone(),
            _ => {
                let mut cams: Vec<_> = self.cfg.cameras.iter().collect();
                cams.sort_by_key(|c| (c.host.clone(), c.channel.unwrap_or(u32::MAX)));
                Arrangement { order: cams.iter().map(|c| c.key()).collect(), grid: None }
            }
        }
    }

    fn undo(&mut self) {
        let Some(last) = self.edit.as_mut().and_then(|e| e.undo.pop()) else { return };
        self.arrange(&last);
        if let Some(e) = &mut self.edit {
            e.now = last;
            e.msg.clear();
        }
    }

    /// Guarda um passo do "Desfazer" quando a organização mudou e o mouse já foi solto.
    fn record_step(&mut self, ctx: &egui::Context) {
        if self.edit.is_none() || ctx.input(|i| i.pointer.any_down()) {
            return;
        }
        let now = self.arrangement();
        if let Some(e) = self.edit.as_mut().filter(|e| e.now != now) {
            e.undo.push(std::mem::replace(&mut e.now, now));
        }
    }

    /// Lista de câmeras ao lado da visão sendo montada.
    fn edit_list(&mut self, ctx: &egui::Context) -> Option<Rect> {
        let view = self.cfg.view.checked_sub(1)?;
        let edit = self.edit.as_mut()?;
        let v = self.cfg.views.get_mut(view)?;
        let panel = egui::SidePanel::right("edit_list").exact_width(230.0).resizable(false).frame(theme::bar());
        let resp = panel.show(ctx, |ui| {
            ui.label(RichText::new("Câmeras").strong());
            ui.colored_label(theme::MUTED, "Arraste para a grade, ou clique para pôr e tirar.");
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                for (i, c) in self.cameras.iter().enumerate() {
                    let used = v.find(&c.key).is_some();
                    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0), Sense::click_and_drag());
                    let p = ui.painter();
                    p.rect_filled(rect, 6.0, if r.hovered() { theme::HOVER } else { theme::CELL });
                    let dot = pos2(rect.left() + 16.0, rect.center().y);
                    if used {
                        p.circle_filled(dot, 5.0, theme::ACCENT);
                    } else {
                        p.circle_stroke(dot, 5.0, Stroke::new(1.5_f32, theme::MUTED));
                    }
                    let at = pos2(rect.left() + 32.0, rect.center().y);
                    let color = if used { theme::TEXT } else { theme::MUTED };
                    p.text(at, Align2::LEFT_CENTER, &c.name, FontId::proportional(14.5), color);
                    if r.drag_started() {
                        edit.drag = Some(Drag { cam: i, grab: (0, 0) });
                    }
                    if r.clicked() {
                        if used {
                            v.remove(&c.key);
                        } else {
                            v.add(&c.key);
                        }
                    }
                    r.on_hover_cursor(egui::CursorIcon::Grab);
                }
            });
        });
        Some(resp.response.rect)
    }

    /// Arraste em andamento: destaca o destino e, ao soltar, muda o lugar.
    fn edit_drag(&mut self, ctx: &egui::Context, area: Rect, slots: &Slots, list: Option<Rect>) {
        let Some(Drag { cam, grab }) = self.edit.as_ref().and_then(|e| e.drag) else { return };
        let (pos, released) = ctx.input(|i| (i.pointer.latest_pos(), i.pointer.any_released()));
        let Some(pos) = pos else { return };
        let key = self.cameras[cam].key.clone();
        let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("drag")));
        ctx.set_cursor_icon(egui::CursorIcon::Grabbing);

        let view = self.cfg.view.checked_sub(1);
        let mut target = None; // (retângulo, destino)
        if area.contains(pos) {
            match view.and_then(|i| self.cfg.views.get(i)) {
                Some(v) => {
                    let size = v.find(&key).map_or(1, |i| v.items[i].size);
                    let cell = |d: f32, total: f32, n: usize, grab: usize| {
                        ((d / total * n as f32) as usize).min(n - 1).saturating_sub(grab).min(n.saturating_sub(size))
                    };
                    let x = cell(pos.x - area.left(), area.width(), v.cols, grab.0);
                    let y = cell(pos.y - area.top(), area.height(), v.rows, grab.1);
                    target = Some((cell_rect(area, v.cols, v.rows, x, y, size), (x, y)));
                }
                None => target = slots.cams.iter().find(|(_, r)| r.contains(pos)).map(|&(c, r)| (r, (c, 0))),
            }
        }
        if let Some((r, _)) = target {
            p.rect_filled(r, 0.0, theme::ACCENT.gamma_multiply(0.25));
            p.rect_stroke(r, 0.0, Stroke::new(3.0_f32, theme::ACCENT), StrokeKind::Inside);
        }
        let ghost = Rect::from_center_size(pos, vec2(192.0, 108.0));
        if let Some(t) = &self.tiles[cam].tex {
            p.image(t.id(), ghost, theme::FULL, Color32::from_white_alpha(215));
        }
        theme::tag(&p, Align2::CENTER_CENTER, ghost.center(), &self.cameras[cam].name, 14.0);

        if released {
            match (target, view) {
                (Some((_, (x, y))), Some(i)) => self.cfg.views[i].place(&key, x, y),
                (Some((_, (other, _))), None) => self.swap_cameras(cam, other),
                (None, Some(i)) if list.is_some_and(|l| l.contains(pos)) => self.cfg.views[i].remove(&key),
                _ => {}
            }
            if let Some(e) = &mut self.edit {
                e.drag = None;
                e.msg.clear();
            }
        }
    }

    // ───────────── mosaico ─────────────

    fn view_bar(&mut self, ui: &mut egui::Ui) {
        // Com muitas visões (ou janela estreita), as abas ocupam uma linha só delas.
        let font = egui::TextStyle::Button.resolve(ui.style());
        let width = |s: &str| ui.painter().layout_no_wrap(s.into(), font.clone(), theme::TEXT).size().x + 34.0;
        let tabs: f32 = width("Todas") + self.cfg.views.iter().map(|v| width(&v.name)).sum::<f32>() + 50.0;
        let locks = self.cfg.views.iter().filter(|v| v.pin.is_some()).count();
        let tabs = tabs + locks as f32 * theme::LOCK_WIDTH;
        let mut pick = None;
        if tabs + 890.0 > ui.available_width() {
            ui.horizontal_wrapped(|ui| pick = self.view_tabs(ui));
            ui.horizontal(|ui| self.view_tools(ui));
        } else {
            ui.horizontal(|ui| {
                pick = self.view_tabs(ui);
                self.view_tools(ui);
            });
        }
        match pick {
            Some(Some(i)) => self.select_view(i),
            Some(None) => self.new_view(),
            None => {}
        }
    }

    /// `Some(Some(n))` = abrir a visão n; `Some(None)` = criar uma.
    fn view_tabs(&self, ui: &mut egui::Ui) -> Option<Option<usize>> {
        let mut pick = None;
        for i in 0..=self.cfg.views.len() {
            let (name, locked) = match i.checked_sub(1) {
                Some(v) => (self.cfg.views[v].name.as_str(), self.cfg.views[v].pin.is_some()),
                None => ("Todas", false),
            };
            if theme::tab(ui, name, self.cfg.view == i, locked).clicked() {
                pick = Some(Some(i));
            }
        }
        let tip = "Criar uma visão: escolha as câmeras, os lugares e os tamanhos";
        if theme::icon_button(ui, Icon::Plus, vec2(34.0, 32.0), tip).clicked() {
            pick = Some(None);
        }
        pick
    }

    fn view_tools(&mut self, ui: &mut egui::Ui) {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if theme::button(ui, Icon::Expand, "Tela cheia").on_hover_text("F11").clicked() {
                self.set_fullscreen(ui.ctx(), true);
            }
            let edit = theme::button(ui, Icon::Grid, "Organizar").on_hover_text("Mudar as câmeras de lugar").clicked();
            let tip = "Criar uma visão nova a partir desta, sem mexer nesta";
            let copy = theme::button(ui, Icon::Copy, "Duplicar").on_hover_text(tip).clicked();
            if self.cfg.view == 0 {
                ui.separator();
                self.per_page_controls(ui);
            }
            if copy {
                self.duplicate_view();
            } else if edit {
                match self.lock().cloned() {
                    Some(sealed) => self.ask_pin(Goal::Unlock(sealed)),
                    None => self.start_edit(),
                }
            }
        });
    }

    /// Da direita para a esquerda, como o resto da barra.
    fn per_page_controls(&mut self, ui: &mut egui::Ui) {
        self.pager(ui);
        let total = self.tiles.len().max(1);
        let per = if self.cfg.per_page == 0 { total } else { self.cfg.per_page.min(total) };
        if per < total && ui.button("Ver todas").clicked() {
            self.cfg.per_page = 0;
            self.page = 0;
            self.save();
            return;
        }
        let width = 232.0;
        let layout = egui::Layout::left_to_right(egui::Align::Center);
        let changed = ui
            .allocate_ui_with_layout(vec2(width, 32.0), layout, |ui| theme::stepper(ui, "Câmeras por tela", per, 1..=total))
            .inner;
        if let Some(n) = changed {
            // Continua mostrando a primeira câmera que estava na tela.
            let first = self.page * per;
            self.cfg.per_page = if n >= total { 0 } else { n };
            self.page = first / n;
            self.save();
        }
    }

    fn pager(&mut self, ui: &mut egui::Ui) {
        let pages = self.pages();
        if pages < 2 {
            return;
        }
        let dragging = self.edit.as_ref().is_some_and(|e| e.drag.is_some());
        let mut step = 0;
        let layout = egui::Layout::left_to_right(egui::Align::Center);
        ui.allocate_ui_with_layout(vec2(140.0, 32.0), layout, |ui| {
            for (kind, d, tip) in [(Icon::Left, pages - 1, "Página anterior"), (Icon::Right, 1, "Próxima página")] {
                let r = theme::icon_button(ui, kind, vec2(34.0, 32.0), tip);
                // Segurar uma câmera arrastada sobre a seta também vira a página.
                let held = dragging
                    && ui.input(|i| i.pointer.latest_pos()).is_some_and(|p| r.rect.contains(p))
                    && self.edit.as_ref().is_some_and(|e| e.last_flip.elapsed() > Duration::from_millis(900));
                if r.clicked() || held {
                    step = d;
                }
                if kind == Icon::Left {
                    ui.label(format!("{} de {pages}", self.page + 1));
                }
            }
        });
        if step != 0 {
            self.page = (self.page + step) % pages;
            if let Some(e) = &mut self.edit {
                e.last_flip = Instant::now();
            }
        }
    }

    pub fn live_ui(&mut self, ctx: &egui::Context) {
        if self.zoom.is_some() {
            self.zoom_ui(ctx);
            return;
        }
        if self.pin.is_none() && !ctx.wants_keyboard_input() {
            let pages = self.pages();
            let key = |k| ctx.input(|i| i.key_pressed(k));
            if key(Key::ArrowRight) {
                self.page = (self.page + 1) % pages;
            }
            if key(Key::ArrowLeft) {
                self.page = (self.page + pages - 1) % pages;
            }
            let dragging = self.edit.as_ref().is_some_and(|e| e.drag.is_some());
            if !dragging && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::Z)) {
                self.undo();
            }
            if key(Key::Escape) {
                if self.edit.is_some() {
                    self.finish_edit(false);
                } else if self.fullscreen {
                    self.set_fullscreen(ctx, false);
                }
            }
        }
        if !self.fullscreen || self.edit.is_some() {
            egui::TopBottomPanel::top("live_bar").frame(theme::bar()).show(ctx, |ui| {
                if self.edit.is_none() {
                    self.view_bar(ui);
                    return;
                }
                self.edit_bar(ui);
                if self.edit.is_some() && self.pages() > 1 {
                    ui.horizontal(|ui| {
                        self.pager(ui);
                        ui.colored_label(theme::MUTED, "Para levar a outra página, segure a câmera sobre a seta.");
                    });
                }
            });
        }
        let list = self.edit_list(ctx);
        let editing = self.edit.is_some();

        let mut action = None;
        egui::CentralPanel::default().frame(egui::Frame::new().fill(theme::BG)).show(ctx, |ui| {
            let area = ui.available_rect_before_wrap();
            if let Some(e) = &mut self.edit {
                e.area = area.size();
            }
            let slots = self.slots(area);
            for r in &slots.empty {
                ui.painter().rect_filled(*r, 0.0, theme::CELL.gamma_multiply(if editing { 1.0 } else { 0.45 }));
                // Em "Todas" não dá para pôr câmera no vazio, então ele não ganha número.
                if self.cfg.view > 0 {
                    let at = r.left_bottom() + vec2(6.0, -6.0);
                    theme::badge(ui.painter(), at, slots.number(*r), theme::BUTTON, theme::MUTED);
                }
                if editing {
                    theme::icon(ui.painter(), r.center(), 18.0, Icon::Plus, theme::MUTED.gamma_multiply(0.5));
                }
            }
            if slots.cams.is_empty() && !editing {
                let t = "Esta visão está vazia. Clique em Organizar para escolher as câmeras.";
                ui.painter().text(area.center(), Align2::CENTER_CENTER, t, FontId::proportional(17.0), theme::TEXT);
            }
            for &(i, rect) in &slots.cams {
                if let Some(a) = self.tile(ui, i, rect, slots.number(rect), editing) {
                    action = Some(a);
                }
            }
            if editing {
                self.edit_drag(ctx, area, &slots, list);
            }
            if self.fullscreen && self.fullscreen_at.is_some_and(|t| t.elapsed() < Duration::from_secs(4)) {
                let at = area.center_top() + vec2(0.0, 16.0);
                theme::tag(ui.painter(), Align2::CENTER_TOP, at, "Esc sai da tela cheia", 16.0);
            }
        });
        self.pin_ui(ctx);
        let view = self.cfg.view.checked_sub(1);
        match (action, view) {
            (Some(TileAction::Open(i)), _) => self.open_zoom(ctx, i),
            (Some(TileAction::Recording(i)), _) => self.open_recording(ctx, i),
            (Some(TileAction::Remove(i)), Some(v)) => self.cfg.views[v].remove(&self.cameras[i].key),
            (Some(TileAction::Resize(i, n)), Some(v)) => self.cfg.views[v].resize(&self.cameras[i].key, n),
            _ => {}
        }
        self.record_step(ctx);
    }

    /// `number` é a posição na tela, para combinar com o porteiro ("passe o pátio para a 3").
    fn tile(&mut self, ui: &mut egui::Ui, i: usize, rect: Rect, number: usize, editing: bool) -> Option<TileAction> {
        let mut action = None;
        let t = &mut self.tiles[i];
        theme::update_tex(ui.ctx(), &mut t.tex, &t.sub);
        // Só processa a resolução que cabe no quadrado.
        let px = rect.width() * ui.ctx().pixels_per_point();
        t.sub.set_size(if px <= 700.0 {
            (640, 360)
        } else if px <= 1050.0 {
            (960, 540)
        } else {
            (0, 0)
        });

        let sense = if editing { Sense::click_and_drag() } else { Sense::click() };
        let r = ui.interact(rect, ui.id().with(("tile", &self.cameras[i].key)), sense);
        let p = ui.painter_at(rect);
        theme::video(&p, rect, t.tex.as_ref(), theme::FULL, t.sub.notice());
        // Embaixo: em cima fica o relógio que a própria câmera escreve na imagem.
        let b = theme::badge(&p, rect.left_bottom() + vec2(6.0, -6.0), number, theme::ACCENT, theme::ON_ACCENT);
        theme::tag(&p, Align2::LEFT_BOTTOM, b.right_bottom() + vec2(4.0, 0.0), &self.cameras[i].name, 13.0);
        let hovered = ui.rect_contains_pointer(rect);
        let outline = Stroke::new(2.0_f32, theme::ACCENT);

        if editing {
            let dragging = self.edit.as_ref().is_some_and(|e| e.drag.is_some());
            let key = &self.cameras[i].key;
            let item = self.current_view().and_then(|v| v.items.iter().find(|it| it.camera == *key));
            let size = item.map_or(1, |it| it.size);
            if hovered && !dragging {
                p.rect_stroke(rect, 0.0, outline, StrokeKind::Inside);
            }
            if item.is_some() && !dragging {
                let max = self.current_view().map_or(1, |v| v.cols.min(v.rows).min(4));
                let b = |n: f32| Rect::from_min_size(rect.right_top() + vec2(-38.0 * n, 6.0), vec2(32.0, 30.0));
                if theme::icon_button_at(ui, b(1.0), ("rm", i), Icon::Close, "Tirar desta visão").clicked() {
                    action = Some(TileAction::Remove(i));
                }
                if max > 1 {
                    let next = if size >= max { 1 } else { size + 1 };
                    let tip = format!("Tamanho {size}x{size}. Clique para {next}x{next}");
                    if theme::icon_button_at(ui, b(2.0), ("size", i), Icon::Bigger, &tip).clicked() {
                        action = Some(TileAction::Resize(i, next));
                    }
                }
            }
            if r.drag_started() {
                let at = ui.input(|i| i.pointer.press_origin()).unwrap_or(rect.center());
                let g = (at - rect.min) / rect.size() * size as f32;
                let grab = ((g.x.max(0.0) as usize).min(size - 1), (g.y.max(0.0) as usize).min(size - 1));
                if let Some(e) = &mut self.edit {
                    e.drag = Some(Drag { cam: i, grab });
                }
            }
            r.on_hover_cursor(egui::CursorIcon::Grab);
            return action;
        }

        if hovered {
            p.rect_stroke(rect, 0.0, outline, StrokeKind::Inside);
            let b = Rect::from_min_size(rect.right_bottom() - vec2(44.0, 42.0), vec2(36.0, 34.0));
            if theme::icon_button_at(ui, b, ("rec", i), Icon::History, "Ver gravação desta câmera").clicked() {
                action = Some(TileAction::Recording(i));
            }
        }
        r.context_menu(|ui| {
            for (label, a) in [("Ampliar", TileAction::Open(i)), ("Ver gravação", TileAction::Recording(i))] {
                if ui.button(label).clicked() {
                    action = Some(a);
                    ui.close_menu();
                }
            }
        });
        if r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() && action.is_none() {
            action = Some(TileAction::Open(i));
        }
        action
    }

    // ───────────── câmera ampliada ─────────────

    /// Mostra (ou troca) a câmera ampliada, no stream principal.
    pub fn open_zoom(&mut self, ctx: &egui::Context, index: usize) {
        let mut stream = Stream::new(self.cameras[index].url_main.clone(), ctx.clone());
        stream.start();
        // Enquanto a imagem grande não chega, mostra a última do mosaico.
        let preview = self.tiles[index].tex.clone();
        self.zoom = Some(Zoom { index, stream, tex: None, shot: None, preview, pan: PanZoom::default() });
    }

    fn zoom_ui(&mut self, ctx: &egui::Context) {
        let mut order = self.shown();
        if self.cfg.view == 0 || order.is_empty() {
            order = (0..self.cameras.len()).collect();
        }
        let Some(z) = &mut self.zoom else { return };
        let index = z.index;
        let n = order.len();
        let here = order.iter().position(|&i| i == index).unwrap_or(0);
        let name = self.cameras[index].name.clone();
        let key = |k| ctx.input(|i| i.key_pressed(k));
        let mut close = key(Key::Escape);
        let (mut recording, mut photo) = (false, false);
        let mut step = if key(Key::ArrowRight) {
            1
        } else if key(Key::ArrowLeft) {
            n - 1
        } else {
            0
        };

        if !self.fullscreen {
            egui::TopBottomPanel::top("zoom_bar").frame(theme::bar()).show(ctx, |ui| {
                ui.horizontal(|ui| {
                    close |= theme::button(ui, Icon::Left, "Voltar").on_hover_text("Esc").clicked();
                    ui.add_space(6.0);
                    ui.label(RichText::new(&name).size(18.0).strong());
                    ui.colored_label(theme::MUTED, format!("{} de {n}", here + 1));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        recording = theme::button(ui, Icon::History, "Ver gravação").clicked();
                        if z.shot.is_some() {
                            photo = theme::button(ui, Icon::Photo, "Foto").on_hover_text("Salvar esta imagem no PC").clicked();
                        }
                        ui.add_space(8.0);
                        ui.colored_label(theme::MUTED, "A rodinha do mouse aproxima a imagem");
                    });
                });
            });
        }
        egui::CentralPanel::default().frame(egui::Frame::new().fill(theme::BG)).show(ctx, |ui| {
            if let Some(f) = theme::update_tex(ctx, &mut z.tex, &z.stream) {
                z.shot = Some(f);
            }
            let rect = ui.available_rect_before_wrap();
            let r = ui.interact(rect, ui.id().with("zoom"), Sense::click_and_drag());
            z.pan.handle(ui, rect, &r);
            if r.double_clicked() {
                if z.pan.scale > 1.01 {
                    z.pan = PanZoom::default();
                } else {
                    close = true;
                }
            }
            let tex = z.tex.as_ref().or(z.preview.as_ref());
            let p = ui.painter_at(rect);
            theme::video(&p, rect, tex, z.pan.uv(), z.stream.notice());
            z.pan.minimap(&p, rect, tex);
            if self.fullscreen {
                theme::tag(&p, Align2::LEFT_TOP, rect.min + vec2(10.0, 10.0), &name, 15.0);
            }
            if n > 1 {
                let b = |x: f32| Rect::from_center_size(pos2(x, rect.center().y), vec2(48.0, 84.0));
                let (left, right) = (b(rect.left() + 36.0), b(rect.right() - 36.0));
                if theme::icon_button_at(ui, left, "prev", Icon::Left, "Câmera anterior (seta esquerda)").clicked() {
                    step = n - 1;
                }
                if theme::icon_button_at(ui, right, "next", Icon::Right, "Próxima câmera (seta direita)").clicked() {
                    step = 1;
                }
            }
        });
        if let (true, Some(f)) = (photo, &z.shot) {
            self.jobs.photo(ctx, f.clone(), &name, chrono::Local::now().naive_local());
        }
        if recording {
            self.open_recording(ctx, index);
        } else if close {
            self.zoom = None;
        } else if step != 0 && n > 1 {
            self.open_zoom(ctx, order[(here + step) % n]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numero_da_posicao_conta_vazios_e_ampliadas() {
        // Grade 3x2 com uma 2x2 no canto: 1 1 2 / 1 1 3.
        let area = Rect::from_min_size(pos2(0.0, 47.0), vec2(1366.0, 700.0));
        let cell = |x, y, size| cell_rect(area, 3, 2, x, y, size);
        let s = Slots { cams: vec![(7, cell(2, 1, 1)), (4, cell(0, 0, 2))], empty: vec![cell(2, 0, 1)] };
        assert_eq!([cell(0, 0, 2), cell(2, 0, 1), cell(2, 1, 1)].map(|r| s.number(r)), [1, 2, 3]);
    }
}
