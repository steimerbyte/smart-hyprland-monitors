//! Deckel-Politik (`shmd` entscheidet über logind).

use std::rc::Rc;

use adw::prelude::*;
use gtk4 as gtk;
use libadwaita as adw;

use shm_gui::dbus::Status;

use super::App;

const POLICIES: [&str; 3] = ["ignore", "suspend", "lock-suspend"];
const POLICY_LABELS: [&str; 3] = ["ignorieren", "suspendieren", "sperren und suspendieren"];

impl App {
    pub(crate) fn lid_group(&self, status: Option<Status>) -> adw::PreferencesGroup {
        let group = adw::PreferencesGroup::new();
        group.set_title("Deckel");

        let policy = adw::ActionRow::builder()
            .title("Zuklappen")
            .subtitle("Suspendieren nur, wenn kein externer Ausgang aktiv ist")
            .build();
        let dropdown = gtk::DropDown::from_strings(&POLICY_LABELS);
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
                ui.send(shm_gui::worker::Cmd::SetLid {
                    policy: policy.to_string(),
                    only_without_external: switch.is_active(),
                });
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

}
