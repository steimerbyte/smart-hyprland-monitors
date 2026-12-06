//! D-Bus-Arbeit in einem eigenen Thread: die GUI schickt Befehle und bekommt Ereignisse
//! zurück. Kein D-Bus-Aufruf läuft im GTK-Hauptthread und blockiert ihn.

use anyhow::Result;
use zbus::zvariant::OwnedValue;

use crate::core::Controller;
use crate::dbus::{Client, Status};
use crate::model::Output;

pub enum Cmd {
    Refresh,
    Apply,
    Reload,
    SetPosition { name: String, x: i32, y: i32 },
    SetField { name: String, key: &'static str, value: OwnedValue },
    SetLid { policy: String, only_without_external: bool },
}

pub enum Event {
    /// Ein Aufruf läuft (Knöpfe sperren) bzw. ist zu Ende.
    Busy(bool),
    /// Neuer Stand aus `shmd`.
    State { outputs: Vec<Output>, status: Option<Status> },
    /// Die Workspaces je Rolle (nur lesend, Scope b).
    Workspaces(Vec<crate::model::Group>),
    /// Hinweis für die Statuszeile.
    Message(String),
    /// Fehlertext für die Statuszeile.
    Error(String),
}

/// Startet den Worker und gibt Befehlssender und Ereignisempfänger zurück.
pub fn spawn(client: Client) -> (async_channel::Sender<Cmd>, async_channel::Receiver<Event>) {
    let (cmd_tx, cmd_rx) = async_channel::unbounded();
    let (ev_tx, ev_rx) = async_channel::unbounded();
    std::thread::spawn(move || {
        let mut controller = Controller::new(client);
        while let Ok(cmd) = cmd_rx.recv_blocking() {
            let busy = !matches!(cmd, Cmd::Refresh);
            let context = match &cmd {
                Cmd::Refresh => "shmd",
                Cmd::Apply => "Anwenden",
                Cmd::Reload => "Neu laden",
                Cmd::SetPosition { .. } => "Position",
                Cmd::SetField { key, .. } => key,
                Cmd::SetLid { .. } => "Deckel",
            };
            if busy {
                let _ = ev_tx.send_blocking(Event::Busy(true));
            }
            let (action, refresh, note): (Result<()>, bool, Option<String>) = match cmd {
                Cmd::Refresh => (controller.refresh(), false, None),
                Cmd::Apply => (controller.apply(), true, Some("Regeln angewendet".into())),
                Cmd::Reload => (controller.reload(), true, Some("Config neu geladen".into())),
                Cmd::SetPosition { name, x, y } => {
                    (controller.set_position(&name, x, y), true, None)
                }
                Cmd::SetField { name, key, value } => (
                    controller.set_fields(&name, &[(key, value)]),
                    true,
                    None,
                ),
                Cmd::SetLid {
                    policy,
                    only_without_external,
                } => {
                    let action = controller.set_lid(&policy, only_without_external);
                    let note = Some(format!("Deckel: {policy}"));
                    (action, true, note)
                }
            };
            match action {
                Ok(()) => {
                    if refresh
                        && let Err(e) = controller.refresh()
                    {
                        let _ = ev_tx.send_blocking(Event::Error(format!("shmd: {e:#}")));
                    }
                    let _ = ev_tx.send_blocking(Event::State {
                        outputs: controller.outputs.clone(),
                        status: controller.status.clone(),
                    });
                    let _ = ev_tx.send_blocking(Event::Workspaces(controller.workspaces.clone()));
                    if let Some(note) = note {
                        let _ = ev_tx.send_blocking(Event::Message(note));
                    }
                }
                Err(e) => {
                    let _ = ev_tx.send_blocking(Event::Error(format!("{context}: {e:#}")));
                }
            }
            if busy {
                let _ = ev_tx.send_blocking(Event::Busy(false));
            }
        }
    });
    (cmd_tx, ev_rx)
}
