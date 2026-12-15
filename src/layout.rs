//! Visões personalizadas: em que quadrado da grade cada câmera fica e de que tamanho.

use serde::{Deserialize, Serialize};

pub const MAX_GRID: usize = 8;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Item {
    /// `CameraCfg::key()` da câmera.
    pub camera: String,
    pub x: usize,
    pub y: usize,
    /// Lado em quadrados: 1 = normal, 2 = ocupa 2x2, 3 = 3x3.
    pub size: usize,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct ViewCfg {
    pub name: String,
    pub cols: usize,
    pub rows: usize,
    /// PIN que trava a organização (ver pin.rs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin: Option<String>,
    #[serde(default)]
    pub items: Vec<Item>,
}

impl ViewCfg {
    pub fn new(name: String) -> Self {
        ViewCfg { name, cols: 3, rows: 3, pin: None, items: Vec::new() }
    }

    /// Visão nova com estas câmeras em sequência, numa grade quase quadrada.
    pub fn with_cameras<'a>(name: String, cams: impl ExactSizeIterator<Item = &'a str>) -> Self {
        let n = cams.len().max(1);
        let cols = (1..MAX_GRID).find(|c| c * c >= n).unwrap_or(MAX_GRID);
        let mut v = ViewCfg { name, cols, rows: n.div_ceil(cols), pin: None, items: Vec::new() };
        for c in cams {
            v.add(c);
        }
        v
    }

    pub fn find(&self, cam: &str) -> Option<usize> {
        self.items.iter().position(|i| i.camera == cam)
    }

    /// Itens que encostam no quadrado (x, y, size), sem contar os de `skip`.
    fn hits(&self, x: usize, y: usize, size: usize, skip: &[usize]) -> Vec<usize> {
        (0..self.items.len())
            .filter(|i| !skip.contains(i))
            .filter(|&i| {
                let o = &self.items[i];
                x < o.x + o.size && o.x < x + size && y < o.y + o.size && o.y < y + size
            })
            .collect()
    }

    fn fits(&self, x: usize, y: usize, size: usize, skip: &[usize]) -> bool {
        x + size <= self.cols && y + size <= self.rows && self.hits(x, y, size, skip).is_empty()
    }

    fn free(&self, size: usize, skip: &[usize]) -> Option<(usize, usize)> {
        (0..self.rows).flat_map(|y| (0..self.cols).map(move |x| (x, y))).find(|&(x, y)| self.fits(x, y, size, skip))
    }

    /// Acha lugar para os itens deslocados: primeiro em `prefer`, depois no primeiro espaço livre.
    /// Se não houver espaço, a grade ganha uma linha (nenhuma câmera some sozinha).
    fn relocate(&mut self, mut moved: Vec<usize>, prefer: Option<(usize, usize)>) {
        while let Some(&i) = moved.first() {
            let size = self.items[i].size;
            let spot = prefer.filter(|&(x, y)| self.fits(x, y, size, &moved)).or_else(|| self.free(size, &moved));
            match spot {
                Some((x, y)) => {
                    self.items[i].x = x;
                    self.items[i].y = y;
                    moved.remove(0);
                }
                None => self.rows += 1,
            }
        }
    }

    /// Coloca a câmera no quadrado. Se já houver outra ali, as duas trocam de lugar.
    pub fn place(&mut self, cam: &str, x: usize, y: usize) {
        let (i, old) = match self.find(cam) {
            Some(i) => (i, Some((self.items[i].x, self.items[i].y))),
            None => {
                self.items.push(Item { camera: cam.into(), x: usize::MAX / 2, y: usize::MAX / 2, size: 1 });
                (self.items.len() - 1, None)
            }
        };
        let size = self.items[i].size;
        let (x, y) = (x.min(self.cols.saturating_sub(size)), y.min(self.rows.saturating_sub(size)));
        let hits = self.hits(x, y, size, &[i]);
        self.items[i].x = x;
        self.items[i].y = y;
        self.relocate(hits, old);
    }

    /// Coloca no primeiro espaço livre.
    pub fn add(&mut self, cam: &str) {
        if self.find(cam).is_none() {
            self.items.push(Item { camera: cam.into(), x: 0, y: 0, size: 1 });
            self.relocate(vec![self.items.len() - 1], None);
        }
    }

    pub fn remove(&mut self, cam: &str) {
        self.items.retain(|i| i.camera != cam);
    }

    pub fn resize(&mut self, cam: &str, size: usize) {
        let Some(i) = self.find(cam) else { return };
        let size = size.clamp(1, self.cols.min(self.rows));
        let x = self.items[i].x.min(self.cols - size);
        let y = self.items[i].y.min(self.rows - size);
        let hits = self.hits(x, y, size, &[i]);
        self.items[i] = Item { x, y, size, camera: self.items[i].camera.clone() };
        self.relocate(hits, None);
    }

    /// Reparte as câmeras pela área (largura x altura), sem buracos evitáveis e com a maior imagem
    /// possível. Mantém a ordem de leitura e o tamanho das que foram ampliadas.
    pub fn distribute(&mut self, w: f32, h: f32) {
        self.items.sort_by_key(|i| (i.y, i.x));
        let Some(biggest) = self.items.iter().map(|i| i.size).max() else { return };
        let mut best: Option<(f32, ViewCfg)> = None;
        for cols in biggest..=MAX_GRID.max(biggest) {
            let mut v = ViewCfg { cols, rows: biggest, ..self.clone() };
            v.relocate((0..v.items.len()).collect(), None);
            // Largura da imagem 16:9 que cabe em cada quadrado.
            let image = (w / cols as f32).min(h / v.rows as f32 * 16.0 / 9.0);
            if best.as_ref().is_none_or(|(b, _)| image > b + 0.5) {
                best = Some((image, v));
            }
        }
        if let Some((_, v)) = best {
            *self = v;
        }
    }

    /// Muda a grade. Devolve false (sem mexer em nada) se as câmeras não couberem.
    pub fn set_grid(&mut self, cols: usize, rows: usize) -> bool {
        let backup = self.clone();
        self.cols = cols.clamp(1, MAX_GRID);
        self.rows = rows.max(1);
        if self.items.iter().any(|i| i.size > self.cols.min(self.rows)) {
            *self = backup;
            return false;
        }
        let wanted = self.rows;
        let out: Vec<usize> = (0..self.items.len())
            .filter(|&i| self.items[i].x + self.items[i].size > self.cols || self.items[i].y + self.items[i].size > self.rows)
            .collect();
        self.relocate(out, None);
        if self.rows != wanted {
            *self = backup;
            return false;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(n: usize) -> ViewCfg {
        let mut v = ViewCfg::new("t".into());
        for i in 0..n {
            v.add(&i.to_string());
        }
        v
    }

    fn check(v: &ViewCfg) {
        for (i, it) in v.items.iter().enumerate() {
            assert!(v.fits(it.x, it.y, it.size, &[i]), "sobreposto ou fora: {v:?}");
        }
    }

    fn pos(v: &ViewCfg, c: &str) -> (usize, usize) {
        let i = &v.items[v.find(c).unwrap()];
        (i.x, i.y)
    }

    #[test]
    fn arrastar_troca_as_duas_de_lugar() {
        let mut v = view(9);
        v.place("0", 2, 2);
        assert_eq!((pos(&v, "0"), pos(&v, "8")), ((2, 2), (0, 0)));
        check(&v);
    }

    #[test]
    fn mover_para_vazio_deixa_buraco() {
        let mut v = view(2);
        v.place("0", 2, 2);
        assert_eq!((pos(&v, "0"), pos(&v, "1")), ((2, 2), (1, 0)));
    }

    #[test]
    fn aumentar_empurra_as_vizinhas_sem_perder_nenhuma() {
        let mut v = view(9);
        v.resize("4", 2);
        assert_eq!(v.items.len(), 9);
        assert!(v.rows > 3);
        check(&v);
        v.place("4", 0, 0);
        check(&v);
        v.place("4", 1, 0); // sobre a própria área antiga
        assert_eq!(v.items.len(), 9);
        check(&v);
    }

    #[test]
    fn nova_camera_sobre_ocupada() {
        let mut v = view(9);
        v.place("nova", 1, 1);
        assert_eq!((pos(&v, "nova"), v.items.len()), ((1, 1), 10));
        check(&v);
    }

    #[test]
    fn visao_com_todas_as_cameras() {
        for (n, grid) in [(0, (1, 1)), (5, (3, 2)), (16, (4, 4)), (100, (8, 13))] {
            let keys: Vec<String> = (0..n).map(|i| i.to_string()).collect();
            let v = ViewCfg::with_cameras("t".into(), keys.iter().map(|k| k.as_str()));
            assert_eq!(((v.cols, v.rows), v.items.len()), (grid, n));
            check(&v);
        }
    }

    #[test]
    fn distribuir_fecha_os_buracos() {
        let mut v = view(4);
        v.set_grid(6, 6);
        v.place("3", 5, 5);
        v.distribute(1600.0, 900.0);
        assert_eq!((v.cols, v.rows, pos(&v, "0"), pos(&v, "3")), (2, 2, (0, 0), (1, 1)));
        check(&v);
        // Uma ampliada continua ampliada: 2x2 + 5 pequenas cabem em 3x3.
        let mut v = view(6);
        v.resize("0", 2);
        v.distribute(1600.0, 900.0);
        assert_eq!((v.cols, v.rows, v.items.len()), (3, 3, 6));
        assert_eq!(v.items[v.find("0").unwrap()].size, 2);
        check(&v);
        let mut v = view(0);
        v.distribute(1600.0, 900.0);
        assert_eq!((v.cols, v.rows), (3, 3));
    }

    #[test]
    fn diminuir_grade() {
        let mut v = view(4);
        v.place("0", 2, 2);
        assert!(v.set_grid(2, 2));
        check(&v);
        let before = v.clone();
        assert!(!v.set_grid(1, 2));
        assert_eq!(v, before);
    }
}
