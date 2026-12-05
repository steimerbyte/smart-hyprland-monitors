//! Anordnungsfläche: zeichnet die Ausgänge und verarbeitet Ziehen.

use std::rc::Rc;

use gtk::prelude::*;
use gtk4 as gtk;

use shm_gui::layout::{self, Guide, Rect, View};
use shm_gui::model::Output;
use shm_gui::worker::Cmd;

use super::App;

#[derive(Clone)]
pub(crate) struct Drag {
    pub(crate) name: String,
    pub(crate) base: Rect,
}

/// Was das Canvas braucht, ohne GTK-Abhängigkeit.
#[derive(Default)]
pub(crate) struct Canvas {
    pub(crate) outputs: Vec<Output>,
    /// Name, Rechteck, aktiv, weicht ab.
    pub(crate) rects: Vec<(String, Rect, bool, bool)>,
    pub(crate) view: View,
    pub(crate) preview: Option<(String, Rect, Vec<Guide>)>,
    pub(crate) drag: Option<Drag>,
    pub(crate) selected: Option<String>,
}

impl Canvas {
    pub(crate) fn new() -> Self {
        Self {
            view: View {
                scale: 1.0,
                ox: 0.0,
                oy: 0.0,
            },
            ..Self::default()
        }
    }

    pub(crate) fn load(&mut self, outputs: Vec<Output>) {
        self.rects = outputs
            .iter()
            .map(|output| {
                let (width, height) = output.size();
                let (x, y) = output.position();
                (
                    output.name.clone(),
                    Rect {
                        x,
                        y,
                        w: width,
                        h: height,
                    },
                    output.enabled(),
                    !output.mismatches().is_empty(),
                )
            })
            .collect();
        self.outputs = outputs;
    }
}

impl App {
    pub(crate) fn wire_canvas(&self) {
        let canvas = self.canvas.clone();
        self.area
            .set_draw_func(move |_area, cr, width, height| {
                let mut state = canvas.borrow_mut();
                let rects: Vec<Rect> = state.rects.iter().map(|(_, r, _, _)| *r).collect();
                let view = View::fit(&rects, width as f64, height as f64, 24.0);
                state.view = view;

                cr.set_source_rgb(0.08, 0.09, 0.11);
                let _ = cr.paint();

                for (name, rect, enabled, mismatch) in state.rects.clone() {
                    let (x, y, w, h) = view.to_px(&rect);
                    if enabled {
                        cr.set_source_rgba(0.20, 0.38, 0.70, 0.55);
                    } else {
                        cr.set_source_rgba(0.35, 0.35, 0.40, 0.30);
                    }
                    if state.selected.as_deref() == Some(name.as_str()) {
                        cr.set_source_rgba(0.26, 0.50, 0.88, 0.75);
                    }
                    cr.rectangle(x, y, w, h);
                    let _ = cr.fill();

                    if mismatch {
                        cr.set_source_rgba(0.95, 0.62, 0.15, 1.0);
                    } else {
                        cr.set_source_rgba(0.85, 0.88, 0.95, 0.9);
                    }
                    cr.set_line_width(1.5);
                    cr.rectangle(x, y, w, h);
                    let _ = cr.stroke();

                    cr.set_source_rgba(0.96, 0.97, 1.0, 0.95);
                    cr.set_font_size(12.0);
                    cr.move_to(x + 8.0, y + 18.0);
                    let _ = cr.show_text(&name);
                    if !enabled {
                        cr.set_font_size(10.0);
                        cr.move_to(x + 8.0, y + 32.0);
                        let _ = cr.show_text("aus");
                    }
                }

                if let Some((_, rect, guides)) = state.preview.clone() {
                    let (x, y, w, h) = view.to_px(&rect);
                    cr.set_source_rgba(0.40, 0.80, 1.0, 0.30);
                    cr.rectangle(x, y, w, h);
                    let _ = cr.fill();
                    cr.set_source_rgba(0.40, 0.85, 1.0, 0.9);
                    cr.set_line_width(1.0);
                    cr.set_dash(&[4.0, 3.0], 0.0);
                    for guide in guides {
                        if guide.vertical {
                            let sx = view.ox + guide.pos as f64 * view.scale;
                            cr.move_to(sx, 0.0);
                            cr.line_to(sx, height as f64);
                        } else {
                            let sy = view.oy + guide.pos as f64 * view.scale;
                            cr.move_to(0.0, sy);
                            cr.line_to(width as f64, sy);
                        }
                        let _ = cr.stroke();
                    }
                    cr.set_dash(&[], 0.0);
                }
            });

        let gesture = gtk::GestureDrag::new();
        gesture.connect_drag_begin({
            let canvas = Rc::clone(&self.canvas);
            move |_gesture, x, y| {
                let mut state = canvas.borrow_mut();
                let rects: Vec<(String, Rect)> = state
                    .rects
                    .iter()
                    .map(|(name, rect, _, _)| (name.clone(), *rect))
                    .collect();
                let view = state.view;
                if let Some(name) = layout::hit(&rects, &view, x, y)
                    && let Some((_, base)) = rects.iter().find(|(n, _)| *n == name)
                {
                    state.drag = Some(Drag {
                        name,
                        base: *base,
                    });
                }
            }
        });
        gesture.connect_drag_update({
            let canvas = Rc::clone(&self.canvas);
            let area = self.area.clone();
            move |_gesture, offset_x, offset_y| {
                let mut state = canvas.borrow_mut();
                let Some(drag) = state.drag.clone() else {
                    return;
                };
                let scale = state.view.scale.max(0.0001);
                let moving = Rect {
                    x: drag.base.x + (offset_x / scale).round() as i32,
                    y: drag.base.y + (offset_y / scale).round() as i32,
                    ..drag.base
                };
                let others: Vec<Rect> = state
                    .rects
                    .iter()
                    .filter(|(name, _, _, _)| *name != drag.name)
                    .map(|(_, rect, _, _)| *rect)
                    .collect();
                let snapped = layout::snap(moving, &others, (8.0 / scale).round() as i32);
                let next = (drag.name.clone(), snapped.rect, snapped.guides);
                // Nur neu zeichnen, wenn sich die Vorschau wirklich ändert.
                if state.preview.as_ref() == Some(&next) {
                    return;
                }
                state.preview = Some(next);
                drop(state);
                area.queue_draw();
            }
        });
        gesture.connect_drag_end({
            let ui = self.clone();
            move |_gesture, _offset_x, _offset_y| {
                let commit = {
                    let mut state = ui.canvas.borrow_mut();
                    state.drag = None;
                    state.preview.take()
                };
                if let Some((name, rect, _)) = commit {
                    ui.send(Cmd::SetPosition {
                        name,
                        x: rect.x,
                        y: rect.y,
                    });
                }
            }
        });
        self.area.add_controller(gesture);
    }
}
