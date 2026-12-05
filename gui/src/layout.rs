//! Geometrie des Anordnungs-Canvas — bewusst ohne GTK, damit sie testbar ist.

use crate::model::Output;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn right(&self) -> i32 {
        self.x + self.w
    }

    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }
}

/// Einrast-Hilfslinie beim Ziehen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Guide {
    pub vertical: bool,
    pub pos: i32,
}

#[derive(Clone, Debug)]
pub struct Snap {
    pub rect: Rect,
    pub guides: Vec<Guide>,
}

/// Ausgangsraum → Canvas-Pixel.
#[derive(Clone, Copy, Debug)]
pub struct View {
    pub scale: f64,
    pub ox: f64,
    pub oy: f64,
}

impl Default for View {
    fn default() -> Self {
        View {
            scale: 1.0,
            ox: 0.0,
            oy: 0.0,
        }
    }
}

impl View {
    /// Alle Rechtecke mit Rand in die Fläche `width`×`height` einpassen.
    pub fn fit(rects: &[Rect], width: f64, height: f64, margin: f64) -> View {
        if rects.is_empty() {
            return View { scale: 1.0, ox: margin, oy: margin };
        }
        let min_x = rects.iter().map(|r| r.x).min().unwrap_or(0);
        let min_y = rects.iter().map(|r| r.y).min().unwrap_or(0);
        let max_x = rects.iter().map(|r| r.right()).max().unwrap_or(0);
        let max_y = rects.iter().map(|r| r.bottom()).max().unwrap_or(0);
        let bw = (max_x - min_x).max(1) as f64;
        let bh = (max_y - min_y).max(1) as f64;
        let avail_w = (width - 2.0 * margin).max(1.0);
        let avail_h = (height - 2.0 * margin).max(1.0);
        let scale = (avail_w / bw).min(avail_h / bh).clamp(0.02, 1.0);
        View {
            scale,
            ox: margin + (avail_w - bw * scale) / 2.0 - min_x as f64 * scale,
            oy: margin + (avail_h - bh * scale) / 2.0 - min_y as f64 * scale,
        }
    }

    pub fn to_px(&self, r: &Rect) -> (f64, f64, f64, f64) {
        (
            self.ox + r.x as f64 * self.scale,
            self.oy + r.y as f64 * self.scale,
            r.w as f64 * self.scale,
            r.h as f64 * self.scale,
        )
    }

    pub fn to_space(&self, px: f64, py: f64) -> (f64, f64) {
        ((px - self.ox) / self.scale, (py - self.oy) / self.scale)
    }
}

/// Rechtecke der Ausgänge im Ausgangsraum, in der Reihenfolge von `outputs`.
pub fn rects_of(outputs: &[Output]) -> Vec<(String, Rect)> {
    outputs
        .iter()
        .map(|o| {
            let (w, h) = o.size();
            let (x, y) = o.position();
            (o.name.clone(), Rect { x, y, w, h })
        })
        .collect()
}

/// Ausgang unter dem Zeiger, der zuletzt gezeichnete zuerst (Überlappungen).
pub fn hit(rects: &[(String, Rect)], view: &View, px: f64, py: f64) -> Option<String> {
    let (sx, sy) = view.to_space(px, py);
    rects
        .iter()
        .rev()
        .find(|(_, r)| {
            sx >= r.x as f64 && sx <= r.right() as f64 && sy >= r.y as f64 && sy <= r.bottom() as f64
        })
        .map(|(name, _)| name.clone())
}

/// Einrasten: jede Kante des bewegten Rechtecks rastet auf Kanten der Nachbarn und auf
/// dem Ursprung ein, wenn sie höchstens `threshold` (Ausgangspixel) entfernt ist.
pub fn snap(moving: Rect, others: &[Rect], threshold: i32) -> Snap {
    let mut best_x: Option<(i32, i32)> = None;
    let mut best_y: Option<(i32, i32)> = None;
    let consider = |best: &mut Option<(i32, i32)>, delta: i32, target: i32| {
        if delta.abs() <= threshold && best.is_none_or(|(d, _)| delta.abs() < d.abs()) {
            *best = Some((delta, target));
        }
    };

    let mut xs = vec![0];
    let mut ys = vec![0];
    for o in others {
        xs.extend([o.x, o.right()]);
        ys.extend([o.y, o.bottom()]);
    }
    for t in xs {
        consider(&mut best_x, t - moving.x, t);
        consider(&mut best_x, t - moving.right(), t);
    }
    for t in ys {
        consider(&mut best_y, t - moving.y, t);
        consider(&mut best_y, t - moving.bottom(), t);
    }

    let mut rect = moving;
    let mut guides = Vec::new();
    if let Some((delta, target)) = best_x {
        rect.x += delta;
        guides.push(Guide { vertical: true, pos: target });
    }
    if let Some((delta, target)) = best_y {
        rect.y += delta;
        guides.push(Guide { vertical: false, pos: target });
    }
    Snap { rect, guides }
}
