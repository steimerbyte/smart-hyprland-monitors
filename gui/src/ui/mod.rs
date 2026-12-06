//! Fenster, Verdrahtung und Ereignisverarbeitung.
//!
//! Die GUI hält keinen D-Bus-Client: Befehle gehen an den Worker, Ereignisse kommen von
//! dort zurück und werden hier auf Widgets angewendet.

pub(crate) mod canvas;
pub(crate) mod chrome;
pub(crate) mod fields;
pub(crate) mod lid;
pub(crate) mod list;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use zbus::zvariant::OwnedValue;

use shm_gui::dbus::{Client, Status};
use shm_gui::model::Output;
use shm_gui::worker::{self, Cmd, Event};

use canvas::Canvas;

#[derive(Clone)]
pub(crate) struct App {
    pub(crate) area: gtk::DrawingArea,
    pub(crate) list: gtk::ListBox,
    /// Die Workspaces je Rolle — nur lesend (Scope b), keine Editier-Widgets.
    pub(crate) workspace_list: gtk::ListBox,
    pub(crate) settings: gtk::Box,
    pub(crate) status: gtk::Label,
    pub(crate) apply: gtk::Button,
    pub(crate) reload: gtk::Button,
    pub(crate) canvas: Rc<RefCell<Canvas>>,
    /// Letzter Stand von `shmd` (Version, Deckel-Politik).
    pub(crate) server: Rc<RefCell<Option<Status>>>,
    pub(crate) tx: async_channel::Sender<Cmd>,
    /// Ein Refresh ist unterwegs; weitere Anfragen werden zu einem Nachlauf zusammengefasst.
    pub(crate) in_flight: Rc<Cell<bool>>,
    pub(crate) dirty: Rc<Cell<bool>>,
}

pub fn run() -> gtk::glib::ExitCode {
    let app = adw::Application::builder()
        .application_id("org.hyprland.SmartMonitors")
        .build();
    app.connect_startup(|_| chrome::install_css());
    app.connect_activate(build_ui);
    app.run()
}

fn build_ui(app: &adw::Application) {
    let client = match Client::session() {
        Ok(client) => client,
        Err(e) => {
            show_error(app, &format!("{e:#}"));
            return;
        }
    };

    let (tx, events) = worker::spawn(client.clone());
    let chrome = chrome::build(app);

    let ui = App {
        area: chrome.area,
        list: chrome.list,
        workspace_list: chrome.workspace_list,
        settings: chrome.settings,
        status: chrome.status,
        apply: chrome.apply,
        reload: chrome.reload,
        canvas: Rc::new(RefCell::new(Canvas::new())),
        server: Rc::new(RefCell::new(None)),
        tx,
        in_flight: Rc::new(Cell::new(false)),
        dirty: Rc::new(Cell::new(false)),
    };

    list::wire(&ui);
    ui.wire_canvas();

    ui.apply.connect_clicked({
        let ui = ui.clone();
        move |_| ui.send(Cmd::Apply)
    });
    ui.reload.connect_clicked({
        let ui = ui.clone();
        move |_| ui.send(Cmd::Reload)
    });

    // Ereignisse des Workers im Hauptthread anwenden.
    let pump = ui.clone();
    gtk::glib::MainContext::default().spawn_local(async move {
        while let Ok(event) = events.recv().await {
            pump.handle(event);
        }
    });

    // Signale von shmd
    let (signal_tx, signal_rx) = async_channel::unbounded::<()>();
    client.watch(signal_tx);
    let watcher = ui.clone();
    gtk::glib::timeout_add_local(Duration::from_millis(200), move || {
        let mut changed = false;
        while signal_rx.try_recv().is_ok() {
            changed = true;
        }
        if changed && watcher.canvas.borrow().drag.is_none() {
            watcher.refresh();
        }
        gtk::glib::ControlFlow::Continue
    });

    ui.refresh();
    chrome.window.present();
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

    fn send(&self, cmd: Cmd) {
        let _ = self.tx.send_blocking(cmd);
    }

    /// Refresh anfordern. Läuft schon einer, merkt sich das nur ein Nachlauf.
    fn refresh(&self) {
        if self.in_flight.replace(true) {
            self.dirty.set(true);
            return;
        }
        self.send(Cmd::Refresh);
    }

    fn handle(&self, event: Event) {
        match event {
            Event::Busy(true) => {
                self.apply.set_sensitive(false);
                self.reload.set_sensitive(false);
                self.message("läuft …");
            }
            Event::Busy(false) => {
                self.apply.set_sensitive(true);
                self.reload.set_sensitive(true);
            }
            Event::Message(text) => self.message(&text),
            Event::Error(text) => self.message(&text),
            Event::State { outputs, status } => {
                self.in_flight.set(false);
                self.apply_state(outputs, status);
                if self.dirty.replace(false) {
                    self.refresh();
                }
            }
            Event::Workspaces(groups) => self.apply_workspaces(groups),
        }
    }

    fn apply_state(&self, outputs: Vec<Output>, status: Option<Status>) {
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
        *self.server.borrow_mut() = status;

        {
            let mut canvas = self.canvas.borrow_mut();
            canvas.load(outputs.clone());
            let known = canvas
                .selected
                .as_deref()
                .is_some_and(|name| outputs.iter().any(|o| o.name == name));
            if !known {
                canvas.selected = outputs.first().map(|o| o.name.clone());
            }
        }

        while let Some(row) = self.list.row_at_index(0) {
            self.list.remove(&row);
        }
        for output in &outputs {
            self.list.append(&list::row_for(output));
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

    /// Die Workspace-Liste fuellen — **nur lesend** (Scope b): keine Editier-Widgets,
    /// keine Rueckmeldung an den Daemon.
    fn apply_workspaces(&self, groups: Vec<shm_gui::model::Group>) {
        while let Some(row) = self.workspace_list.row_at_index(0) {
            self.workspace_list.remove(&row);
        }
        for group in &groups {
            let row = gtk::ListBoxRow::new();
            let body = gtk::Box::new(gtk::Orientation::Vertical, 2);
            body.set_margin_top(6);
            body.set_margin_bottom(6);
            body.set_margin_start(10);
            body.set_margin_end(10);
            let title = gtk::Label::new(Some(&format!("{} ({})", group.role, group.output)));
            title.set_xalign(0.0);
            title.add_css_class("heading");
            body.append(&title);
            for entry in &group.workspaces {
                let marks = format!(
                    "{}{}",
                    if entry.active { "aktiv " } else { "" },
                    if entry.occupied { "belegt" } else { "" }
                );
                let label = gtk::Label::new(Some(&format!(
                    "  {} {marks} {} Fenster",
                    entry.address, entry.windows
                )));
                label.set_xalign(0.0);
                label.add_css_class("dim-label");
                body.append(&label);
            }
            row.set_child(Some(&body));
            self.workspace_list.append(&row);
        }
    }

    fn select(&self, name: &str) {
        self.canvas.borrow_mut().selected = Some(name.to_string());
        self.rebuild_settings();
        self.area.queue_draw();
    }

    fn set_field(&self, key: &'static str, value: OwnedValue) {
        let Some(name) = self.canvas.borrow().selected.clone() else {
            return;
        };
        self.send(Cmd::SetField { name, key, value });
    }
}
