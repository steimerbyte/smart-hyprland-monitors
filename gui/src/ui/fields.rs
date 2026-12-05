//! Einstellungen rechts: Deckel-Politik und Felder des gewählten Ausgangs.

use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;
use zbus::zvariant::{OwnedValue, Str};

use shm_gui::model::{Output, TRANSFORMS};

use super::App;

impl App {
    pub(crate) fn rebuild_settings(&self) {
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
                self.server.borrow().clone(),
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
                ui.set_field("mode", OwnedValue::from(Str::from(entry.text().to_string())));
            });
        }

        let refresh_row = adw::ActionRow::builder()
            .title("Bildwiederholrate (Hz)")
            .build();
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
}
