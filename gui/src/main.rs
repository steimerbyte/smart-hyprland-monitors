//! `shm-gui` — Fenster für Smart Hyprland Monitors.
//!
//! Spricht ausschließlich D-Bus mit `org.hyprland.SmartMonitors1`; Config und
//! wlr-output-management kennt diese Anwendung nicht.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use adw::prelude::*;
use zbus::zvariant::{OwnedValue, Str};

use shm_gui::core::Controller;
use shm_gui::dbus::Client;
use shm_gui::layout::{self, Guide, Rect, View};
use shm_gui::model::{Output, TRANSFORMS};

const POLICIES: [&str; 3] = ["ignore", "suspend", "lock-suspend"];
const POLICY_LABELS: [&str; 3] = ["ignorieren", "suspendieren", "sperren und suspendieren"];

#[derive(Clone)]
struct Drag {
    name: String,
    base: Rect,
}

/// Was das Canvas braucht, ohne GTK-Abhängigkeit.
#[derive(Default)]
struct Canvas {
    outputs: Vec<Output>,
    /// Name, Rechteck, aktiv, weicht ab.
    rects: Vec<(String, Rect, bool, bool)>,
    view: View,
    preview: Option<(String, Rect, Vec<Guide>)>,
    drag: Option<Drag>,
    selected: Option<String>,
}

impl Canvas {
    fn new() -> Self {
        Self {
            view: View {
                scale: 1.0,
                ox: 0.0,
                oy: 0.0,
            },
            ..Self::default()
        }
    }

    fn load(&mut self, outputs: Vec<Output>) {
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

#[derive(Clone)]
struct App {
    controller: Rc<RefCell<Controller>>,
    canvas: Rc<RefCell<Canvas>>,
    area: gtk::DrawingArea,
    list: gtk::ListBox,
    settings: gtk::Box,
    status: gtk::Label,
}

fn main() -> gtk::glib::ExitCode {
    let app = adw::Application::builder()
        .application_id("org.hyprland.SmartMonitors")
        .build();
    app.connect_startup(|_| install_css());
    app.connect_activate(build_ui);
    app.run()
}

fn install_css() {
    let provider = gtk::CssProvider::new();
    provider.load_from_data(".arrangement { background-color: #14161b; border-radius: 8px; }");
    if let Some(display) = gtk::gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
}

fn build_ui(app: &adw::Application) {
    let client = match Client::session() {
        Ok(client) => client,
        Err(e) => {
            show_error(app, &format!("{e:#}"));
            return;
        }
    };

    let controller = Rc::new(RefCell::new(Controller::new(client.clone())));
    let canvas = Rc::new(RefCell::new(Canvas::new()));

    let status = gtk::Label::new(None);
    status.add_css_class("dim-label");
    status.set_ellipsize(gtk::pango::EllipsizeMode::End);

    let header = gtk::HeaderBar::new();
    header.set_title_widget(Some(&status));

    let apply = gtk::Button::with_label("Anwenden");
    apply.add_css_class("suggested-action");
    let reload = gtk::Button::with_label("Neu laden");
    header.pack_end(&apply);
    header.pack_end(&reload);

    let list = gtk::ListBox::new();
    list.set_selection_mode(gtk::SelectionMode::Single);
    list.add_css_class("navigation-sidebar");

    let area = gtk::DrawingArea::new();
    area.set_hexpand(true);
    area.set_vexpand(true);
    area.set_content_height(260);
    area.add_css_class("arrangement");

    let left = gtk::Box::new(gtk::Orientation::Vertical, 8);
    left.set_margin_top(12);
    left.set_margin_bottom(12);
    left.set_margin_start(12);
    left.set_margin_end(12);
    let outputs_label = gtk::Label::new(Some("Ausgänge"));
    outputs_label.set_xalign(0.0);
    outputs_label.add_css_class("heading");
    let list_scroll = gtk::ScrolledWindow::builder()
        .child(&list)
        .min_content_height(160)
        .vexpand(true)
        .build();
    let hint = gtk::Label::new(Some("Ziehen verschiebt den Ausgang."));
    hint.set_xalign(0.0);
    hint.add_css_class("dim-label");
    left.append(&outputs_label);
    left.append(&list_scroll);
    left.append(&area);
    left.append(&hint);

    let settings = gtk::Box::new(gtk::Orientation::Vertical, 12);
    settings.set_margin_top(18);
    settings.set_margin_bottom(18);
    settings.set_margin_start(18);
    settings.set_margin_end(18);
    let settings_scroll = gtk::ScrolledWindow::builder()
        .child(&settings)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .max_content_height(560)
        .min_content_height(240)
        .build();

    let paned = gtk::Paned::new(gtk::Orientation::Horizontal);
    paned.set_position(380);
    paned.set_start_child(Some(&left));
    paned.set_end_child(Some(&settings_scroll));

    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title("Smart Hyprland Monitors")
        .default_width(1180)
        .default_height(720)
        .build();
    window.set_titlebar(Some(&header));
    window.set_child(Some(&paned));

    let ui = App {
        controller: controller.clone(),
        canvas: canvas.clone(),
        area: area.clone(),
        list: list.clone(),
        settings,
        status,
    };

    // Auswahl in der Liste
    list.connect_row_selected({
        let ui = ui.clone();
        move |_, row| {
            let Some(row) = row else { return };
            let index = row.index();
            if index < 0 {
                return;
            }
            let name = ui
                .canvas
                .borrow()
                .outputs
                .get(index as usize)
                .map(|o| o.name.clone());
            if let Some(name) = name {
                ui.select(&name);
            }
        }
    });

    apply.connect_clicked({
        let ui = ui.clone();
        move |_| match ui.controller.borrow().apply() {
            Ok(()) => {
                ui.message("Regeln angewendet");
                ui.schedule_refresh();
            }
            Err(e) => ui.message(&format!("Anwenden: {e:#}")),
        }
    });
    reload.connect_clicked({
        let ui = ui.clone();
        move |_| match ui.controller.borrow().reload() {
            Ok(()) => {
                ui.message("Config neu geladen");
                ui.schedule_refresh();
            }
            Err(e) => ui.message(&format!("Neu laden: {e:#}")),
        }
    });

    ui.wire_canvas();

    // Signale von shmd
    let (tx, rx) = async_channel::unbounded::<()>();
    client.watch(tx);
    let watcher = ui.clone();
    gtk::glib::timeout_add_local(Duration::from_millis(200), move || {
        let mut changed = false;
        while rx.try_recv().is_ok() {
            changed = true;
        }
        if changed && watcher.canvas.borrow().drag.is_none() {
            watcher.refresh();
        }
        gtk::glib::ControlFlow::Continue
    });

    ui.refresh();
    window.present();
}

fn show_error(app: &adw::Application, text: &str) {
    let window = gtk::ApplicationWindow::builder()
        .application(app)
        .title("Smart Hyprland Monitors")
        .default_width(560)
        .default_height(240)
        .build();
    let label = gtk::Label::new(Some(text));
    label.set_wrap(true);
    label.set_margin_top(24);
    label.set_margin_bottom(24);
    label.set_margin_start(24);
    label.set_margin_end(24);
    window.set_child(Some(&label));
    window.present();
}

impl App {
    fn message(&self, text: &str) {
        self.status.set_text(text);
    }

    /// Refresh aus einem Signal heraus verschieben: das Widget, dessen Signal läuft,
    /// kann dabei abgebaut werden.
    fn schedule_refresh(&self) {
        let ui = self.clone();
        gtk::glib::idle_add_local_once(move || ui.refresh());
    }

    fn refresh(&self) {
        if let Err(e) = self.controller.borrow_mut().refresh() {
            self.message(&format!("shmd: {e:#}"));
            return;
        }
        let (outputs, status) = {
            let controller = self.controller.borrow();
            (controller.outputs.clone(), controller.status.clone())
        };

        match &status {
            Some(s) if s.other_manager => self.message(&format!(
                "shmd {} — WARNUNG: ein anderer Client hält die Einträge (kanshi?)",
                s.version
            )),
            Some(s) => self.message(&format!(
                "shmd {} — einziger Ausgangs-Client · Deckel: {}",
                s.version, s.lid_policy
            )),
            None => {}
        }

        {
            let mut canvas = self.canvas.borrow_mut();
            canvas.load(outputs.clone());
            let known = canvas.selected.as_deref().is_some_and(|name| {
                outputs.iter().any(|o| o.name == name)
            });
            if !known {
                canvas.selected = outputs.first().map(|o| o.name.clone());
            }
        }

        while let Some(row) = self.list.row_at_index(0) {
            self.list.remove(&row);
        }
        for output in &outputs {
            self.list.append(&row_for(output));
        }

        let selected = self.canvas.borrow().selected.clone();
        if let Some(index) = selected
            .as_deref()
            .and_then(|name| outputs.iter().position(|o| o.name == name))
            && let Some(row) = self.list.row_at_index(index as i32)
            && self.list.selected_row().as_ref() != Some(&row)
        {
            self.list.select_row(Some(&row));
        }

        self.rebuild_settings();
        self.area.queue_draw();
    }

    fn select(&self, name: &str) {
        self.canvas.borrow_mut().selected = Some(name.to_string());
        self.rebuild_settings();
        self.area.queue_draw();
    }

    fn set_field(&self, key: &str, value: OwnedValue) {
        let Some(name) = self.canvas.borrow().selected.clone() else {
            return;
        };
        if let Err(e) = self.controller.borrow().set_fields(&name, &[(key, value)]) {
            self.message(&format!("{key}: {e:#}"));
            return;
        }
        self.schedule_refresh();
    }

    fn rebuild_settings(&self) {
        while let Some(child) = self.settings.first_child() {
            self.settings.remove(&child);
        }

        let (output, status) = {
            let canvas = self.canvas.borrow();
            let selected = canvas.selected.clone();
            (
                selected.and_then(|name| {
                    canvas
                        .outputs
                        .iter()
                        .find(|o| o.name == name)
                        .cloned()
                }),
                self.controller.borrow().status.clone(),
            )
        };

        self.settings.append(&self.lid_group(status));

        let Some(output) = output else {
            let empty = gtk::Label::new(Some("Kein Ausgang ausgewählt."));
            empty.set_xalign(0.0);
            empty.add_css_class("dim-label");
            self.settings.append(&empty);
            return;
        };
        self.settings.append(&self.output_group(&output));
    }

    fn lid_group(&self, status: Option<shm_gui::dbus::Status>) -> adw::PreferencesGroup {
        let group = adw::PreferencesGroup::new();
        group.set_title("Deckel");

        let policy = adw::ActionRow::builder()
            .title("Zuklappen")
            .subtitle("Suspendieren nur, wenn kein externer Ausgang aktiv ist")
            .build();
        let dropdown =
            gtk::DropDown::from_strings(&POLICY_LABELS);
        let current = status
            .as_ref()
            .map(|s| s.lid_policy.as_str())
            .unwrap_or("suspend");
        dropdown.set_selected(
            POLICIES
                .iter()
                .position(|p| *p == current)
                .unwrap_or(1) as u32,
        );
        policy.add_suffix(&dropdown);

        let only_row = adw::ActionRow::builder()
            .title("Nur ohne externe Ausgänge")
            .build();
        let only = gtk::Switch::new();
        only.set_active(
            status
                .as_ref()
                .map(|s| s.lid_only_without_external)
                .unwrap_or(true),
        );
        only.set_valign(gtk::Align::Center);
        only_row.add_suffix(&only);

        {
            let ui = self.clone();
            let menu = dropdown.clone();
            let switch = only.clone();
            let update: Rc<dyn Fn()> = Rc::new(move || {
                let index = menu.selected() as usize;
                let policy = POLICIES.get(index).copied().unwrap_or("suspend");
                if let Err(e) = ui.controller.borrow().set_lid(policy, switch.is_active()) {
                    ui.message(&format!("Deckel: {e:#}"));
                } else {
                    ui.message(&format!("Deckel: {policy}"));
                }
            });
            let changed = update.clone();
            dropdown.connect_selected_notify(move |_| changed());
            let toggled = update.clone();
            only.connect_active_notify(move |_| toggled());
        }

        group.add(&policy);
        group.add(&only_row);
        group
    }

    fn output_group(&self, output: &Output) -> adw::PreferencesGroup {
        let group = adw::PreferencesGroup::new();
        group.set_title(&format!("{} — {}", output.name, output.description));

        let enabled_row = adw::ActionRow::builder().title("Aktiv").build();
        let enabled = gtk::Switch::new();
        enabled.set_active(output.enabled());
        enabled.set_valign(gtk::Align::Center);
        enabled_row.add_suffix(&enabled);
        {
            let ui = self.clone();
            enabled.connect_active_notify(move |switch| {
                ui.set_field("enabled", OwnedValue::from(switch.is_active()));
            });
        }

        let mode_text = output
            .mode()
            .map(|(w, h)| format!("{w}x{h}"))
            .unwrap_or_default();
        let mode_row = adw::ActionRow::builder()
            .title("Modus")
            .subtitle("BreitexHöhe, z. B. 1920x1080")
            .build();
        let mode = gtk::Entry::new();
        mode.set_text(&mode_text);
        mode.set_width_chars(12);
        mode.set_valign(gtk::Align::Center);
        mode_row.add_suffix(&mode);
        {
            let ui = self.clone();
            mode.connect_activate(move |entry| {
                ui.set_field(
                    "mode",
                    OwnedValue::from(Str::from(entry.text().to_string())),
                );
            });
        }

        let refresh_row = adw::ActionRow::builder().title("Bildwiederholrate (Hz)").build();
        let refresh = gtk::SpinButton::with_range(1.0, 500.0, 1.0);
        refresh.set_digits(3);
        refresh.set_value(output.refresh().unwrap_or(60.0));
        refresh.set_valign(gtk::Align::Center);
        refresh_row.add_suffix(&refresh);
        {
            let ui = self.clone();
            refresh.connect_value_changed(move |spin| {
                ui.set_field("refresh", OwnedValue::from(spin.value()));
            });
        }

        let scale_row = adw::ActionRow::builder().title("Skalierung").build();
        let scale = gtk::SpinButton::with_range(0.25, 4.0, 0.05);
        scale.set_digits(2);
        scale.set_value(output.scale());
        scale.set_valign(gtk::Align::Center);
        scale_row.add_suffix(&scale);
        {
            let ui = self.clone();
            scale.connect_value_changed(move |spin| {
                ui.set_field("scale", OwnedValue::from(spin.value()));
            });
        }

        let transform_row = adw::ActionRow::builder().title("Drehung").build();
        let transform = gtk::DropDown::from_strings(&TRANSFORMS);
        let current = output.transform();
        transform.set_selected(
            TRANSFORMS
                .iter()
                .position(|t| *t == current)
                .unwrap_or(0) as u32,
        );
        transform.set_valign(gtk::Align::Center);
        transform_row.add_suffix(&transform);
        {
            let ui = self.clone();
            transform.connect_selected_notify(move |dropdown| {
                let index = dropdown.selected() as usize;
                if let Some(value) = TRANSFORMS.get(index) {
                    ui.set_field("transform", OwnedValue::from(Str::from(*value)));
                }
            });
        }

        let position_row = adw::ActionRow::builder()
            .title("Position")
            .subtitle("XxY, z. B. 1920x0")
            .build();
        let position = gtk::Entry::new();
        let (x, y) = output.position();
        position.set_text(&format!("{x}x{y}"));
        position.set_width_chars(12);
        position.set_valign(gtk::Align::Center);
        position_row.add_suffix(&position);
        {
            let ui = self.clone();
            position.connect_activate(move |entry| {
                ui.set_field(
                    "position",
                    OwnedValue::from(Str::from(entry.text().to_string())),
                );
            });
        }

        let vrr_row = adw::ActionRow::builder().title("VRR").build();
        let vrr = gtk::Switch::new();
        vrr.set_active(output.vrr());
        vrr.set_valign(gtk::Align::Center);
        vrr_row.add_suffix(&vrr);
        {
            let ui = self.clone();
            vrr.connect_active_notify(move |switch| {
                ui.set_field("vrr", OwnedValue::from(switch.is_active()));
            });
        }

        for row in [
            &enabled_row,
            &mode_row,
            &refresh_row,
            &scale_row,
            &transform_row,
            &position_row,
            &vrr_row,
        ] {
            group.add(row);
        }

        let mismatches = output.mismatches();
        if !mismatches.is_empty() {
            let row = adw::ActionRow::builder()
                .title("Weicht ab")
                .subtitle(mismatches.join(", "))
                .build();
            group.add(&row);
        }
        if let Some(raw) = &output.current_raw {
            let row = adw::ActionRow::builder()
                .title("Istwert")
                .subtitle(raw.clone())
                .build();
            group.add(&row);
        }
        group
    }

    fn wire_canvas(&self) {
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
            let canvas = self.canvas.clone();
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
            let canvas = self.canvas.clone();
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
                state.preview = Some((drag.name.clone(), snapped.rect, snapped.guides));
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
                if let Some((name, rect, _)) = commit
                    && let Err(e) = ui.controller.borrow().set_position(&name, rect.x, rect.y)
                {
                    ui.message(&format!("Position: {e:#}"));
                }
                ui.schedule_refresh();
            }
        });
        self.area.add_controller(gesture);
    }
}

fn row_for(output: &Output) -> gtk::ListBoxRow {
    let row = gtk::ListBoxRow::new();
    let body = gtk::Box::new(gtk::Orientation::Vertical, 2);
    body.set_margin_top(6);
    body.set_margin_bottom(6);
    body.set_margin_start(10);
    body.set_margin_end(10);

    let title = gtk::Label::new(Some(&output.name));
    title.set_xalign(0.0);
    title.add_css_class("heading");
    body.append(&title);

    let mode = output
        .mode()
        .map(|(w, h)| format!("{w}x{h}"))
        .unwrap_or_else(|| "–".to_string());
    let detail = gtk::Label::new(Some(&format!(
        "{mode} · {} · {}",
        shm_gui::model::format_refresh(output.refresh()),
        output.transform()
    )));
    detail.set_xalign(0.0);
    detail.add_css_class("dim-label");
    body.append(&detail);

    let mismatches = output.mismatches();
    if !mismatches.is_empty() {
        let warn = gtk::Label::new(Some(&format!("weicht ab: {}", mismatches.join(", "))));
        warn.set_xalign(0.0);
        warn.add_css_class("warning");
        body.append(&warn);
    }

    row.set_child(Some(&body));
    row
}
