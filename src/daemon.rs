//! Der Daemon: D-Bus-Schnittstelle, Hyprland-Ereignisse und Deckel in eigenen Threads.
//!
//! `shmd` muss der **erste** `zwlr_output_manager_v1`-Client sein — Hyprland liest den
//! Zustand des ersten Managers, alle weiteren werden mit `succeeded` abgespeist und
//! bewirken nichts (M0-BERICHT.md).

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use shm_dbus as dbus;

use crate::config::Config;
use crate::engine;
use crate::hypr::{Event, EventStream, Ipc};
use crate::service::Service;
use crate::wlr::Client;

pub struct Options {
    pub config: PathBuf,
    pub state: PathBuf,
    pub verbose: bool,
    pub bind_version: Option<u32>,
    pub selfcheck: bool,
}

/// Die zuletzt ausgefuehrte Deckel-Aktion — von beiden Pfaden geteilt (Deckel-Ereignis und
/// Monitor-Ereignis), damit ein Monitor-Ereignis nicht erneut suspendiert, wenn sich an der
/// Lage nichts geaendert hat.
type LastAction = Arc<Mutex<Option<lid::Action>>>;

pub fn run(opts: Options) -> Result<(), String> {
    let config = Config::load(&opts.config)?;
    let ipc = Ipc::new()?;
    let mut client = Client::connect(opts.verbose, opts.bind_version)?;
    let events = ipc.events()?;

    let effective = if opts.selfcheck {
        client.refresh()?;
        let connected = ipc.monitors_all()?;
        let with_windows = ipc.monitors_with_windows().unwrap_or_default();
        let target = engine::pick_probe_head(&config, &client.heads(), &connected, &with_windows);
        match target {
            Some(name) => {
                let check = engine::selfcheck(&mut client, &ipc, &name)?;
                eprintln!("shmd: Erst-Manager-Pruefung: {}", check.detail);
                if !check.effective {
                    eprintln!(
                        "shmd: WARNUNG: ein anderer Client haelt die Eintraege — Aenderungen \
                         kommen nicht an. Beenden: {}",
                        engine::suspected_managers().join(", ")
                    );
                }
                Some(check.effective)
            }
            None => {
                eprintln!(
                    "shmd: Erst-Manager-Pruefung uebersprungen — kein aktiver Ausgang mit \
                     Regel (ein vom Deckel abgeschaltetes Panel ist unbrauchbar)"
                );
                None
            }
        }
    } else {
        None
    };

    let service = Arc::new(Service::new(
        ipc,
        opts.config.clone(),
        opts.state.clone(),
        config,
        client,
        effective,
    ));

    match service.reconcile() {
        Ok(_) => eprintln!("shmd: Start — Regeln gegen den Ist-Zustand gehalten"),
        Err(e) => eprintln!("shmd: Start fehlgeschlagen: {e}"),
    }

    let server = Arc::new(dbus::serve(service.clone()).map_err(|e| format!("D-Bus: {e}"))?);
    eprintln!("shmd: {} auf dem Session-Bus", dbus::BUS_NAME);

    // Lebensdauer: bis der Prozess endet. logind gibt den Inhibitor beim Schliessen frei.
    let _inhibitor = match lid::hold_lid_inhibitor() {
        Ok(inhibitor) => {
            eprintln!("shmd: handle-lid-switch-Inhibitor gehalten");
            Some(inhibitor)
        }
        Err(e) => {
            eprintln!("shmd: kein Inhibitor ({e}) — logind behandelt den Deckel selbst");
            None
        }
    };

    let last_action: LastAction = Arc::new(Mutex::new(None));
    {
        let service = service.clone();
        let server = server.clone();
        let last_action = last_action.clone();
        std::thread::spawn(move || event_loop(&service, &server, events, &last_action));
    }
    {
        let service = service.clone();
        let last_action = last_action.clone();
        std::thread::spawn(move || lid_loop(&service, &last_action));
    }

    eprintln!("shmd: laeuft");
    loop {
        std::thread::park();
    }
}

fn event_loop(
    service: &Service,
    server: &dbus::Server,
    mut events: EventStream,
    last: &LastAction,
) {
    // Deckel-Werkzeug fuer den Ereignis-Pfad; fehlt es, bleibt die Deckel-Aktion hier
    // unveraendert (der Lid-Pfad laeuft weiter).
    let suspender = lid::Suspender::system()
        .map_err(|e| eprintln!("shmd: Suspend im Ereignis-Pfad nicht verfuegbar: {e}"))
        .ok();
    loop {
        match events.next_event() {
            Ok(Some(event)) => {
                let relevant = matches!(
                    event,
                    Event::MonitorAdded(_)
                        | Event::MonitorRemoved(_)
                        | Event::FocusedMon(_)
                        | Event::Dpms(_)
                        | Event::ConfigReloaded
                );
                if !relevant {
                    continue;
                }
                eprintln!("shmd: Ereignis {event:?}");
                match service.reconcile() {
                    Ok(_) => {
                        let _ = server.emit_outputs_changed();
                    }
                    Err(e) => eprintln!("shmd: Anwenden fehlgeschlagen: {e}"),
                }
                // Ein Kabel-/Dock-Wechsel aendert die Deckel-Lage, ohne dass ein
                // Lid-Ereignis kommt — die Policy wird hier neu bewertet.
                if let Some(suspender) = &suspender {
                    lid_on_monitor_event(service, suspender, last);
                }
            }
            Ok(None) => {
                eprintln!("shmd: Event-Socket geschlossen — Ende");
                return;
            }
            Err(e) => {
                eprintln!("shmd: Ereignis-Fehler: {e}");
                return;
            }
        }
    }
}

/// F2: Deckel-Aktion bei einem Monitor-Ereignis neu bewerten.
///
/// Der Deckelzustand kommt aus logind, nicht aus dem Ereignis. Gehandelt wird nur bei
/// geschlossenem Deckel und nur, wenn die Lage eine andere Aktion verlangt als die zuletzt
/// ausgefuehrte — sonst suspendierte jedes weitere Ereignis erneut.
fn lid_on_monitor_event(service: &Service, suspender: &lid::Suspender, last: &LastAction) {
    let closed = match lid::lid_closed() {
        Ok(closed) => closed,
        Err(e) => {
            eprintln!("shmd: Deckelzustand nicht lesbar: {e}");
            return;
        }
    };
    if !closed {
        return;
    }
    let action = service.lid_action();
    let mut guard = last.lock().unwrap_or_else(|e| e.into_inner());
    let Some(action) = lid_action_on_monitor_event(closed, action, *guard) else {
        return;
    };
    *guard = Some(action);
    drop(guard);
    eprintln!("shmd: Monitor-Ereignis bei geschlossenem Deckel — {action:?}");
    run_action(service, suspender, action);
}

/// F2: Was ein Monitor-Ereignis mit dem Deckel macht — `None`, wenn nichts zu tun ist.
///
/// Deckel offen: nichts. Lage unveraendert (`last` ist schon diese Aktion): nichts, sonst
/// suspendierte der Daemon bei jedem weiteren Ereignis erneut.
fn lid_action_on_monitor_event(
    closed: bool,
    action: lid::Action,
    last: Option<lid::Action>,
) -> Option<lid::Action> {
    (closed && last != Some(action)).then_some(action)
}

fn lid_loop(service: &Service, last: &LastAction) {
    let mut watcher = match lid::LidWatcher::system() {
        Ok(watcher) => watcher,
        Err(e) => {
            eprintln!("shmd: Deckel nicht beobachtbar: {e}");
            return;
        }
    };
    let suspender = match lid::Suspender::system() {
        Ok(suspender) => suspender,
        Err(e) => {
            eprintln!("shmd: Suspend nicht verfuegbar: {e}");
            return;
        }
    };
    // Der erste `next_state()` liefert den beim Verbinden geltenden Zustand, danach nur
    // Aenderungen. Ein Daemon-Neustart bei zugeklapptem Deckel wendet ihn damit selbst an.
    loop {
        match watcher.next_state() {
            Ok(closed) => lid_change(service, &suspender, last, closed),
            Err(e) => {
                eprintln!("shmd: Deckel-Ereignis beendet: {e}");
                return;
            }
        }
    }
}

/// Eine Deckel-Meldung ausfuehren — auch beim Start, damit "Deckel zu" den
/// Daemon-Neustart ueberlebt.
fn lid_change(service: &Service, suspender: &lid::Suspender, last: &LastAction, closed: bool) {
    if !closed {
        match service.panel(true) {
            Ok(report) => eprintln!("shmd: Deckel auf — {report}"),
            Err(e) => eprintln!("shmd: Panel an: {e}"),
        }
        return;
    }
    let action = service.lid_action();
    eprintln!("shmd: Deckel zu — {action:?}");
    *last.lock().unwrap_or_else(|e| e.into_inner()) = Some(action);
    run_action(service, suspender, action);
}

fn run_action(service: &Service, suspender: &lid::Suspender, action: lid::Action) {
    match action {
        lid::Action::Nothing => {}
        lid::Action::PanelOff => match service.panel(false) {
            Ok(report) => eprintln!("shmd: Panel aus: {report}"),
            Err(e) => eprintln!("shmd: Panel aus: {e}"),
        },
        lid::Action::Suspend => {
            if let Err(e) = suspender.suspend() {
                eprintln!("shmd: Suspend: {e}");
            }
        }
        lid::Action::LockAndSuspend => {
            let _ = std::process::Command::new("loginctl")
                .arg("lock-session")
                .status();
            if let Err(e) = suspender.suspend() {
                eprintln!("shmd: Suspend: {e}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Die Policy des Owners: suspendieren, aber nur ohne externen Ausgang.
    fn action(external_active: bool) -> lid::Action {
        lid::evaluate(lid::LidPolicy::Suspend, true, external_active)
    }

    /// F2 (a): Deckel zu, der letzte externe Ausgang ist weg — die Policy verlangt Suspend.
    #[test]
    fn monitor_event_suspends_when_the_external_output_is_gone() {
        assert_eq!(
            lid_action_on_monitor_event(true, action(false), Some(lid::Action::PanelOff)),
            Some(lid::Action::Suspend)
        );
    }

    /// F2 (b): Deckel zu, ein externer Ausgang ist noch aktiv — es bleibt bei PanelOff.
    #[test]
    fn monitor_event_keeps_panel_off_while_an_external_output_is_active() {
        assert_eq!(
            lid_action_on_monitor_event(true, action(true), Some(lid::Action::PanelOff)),
            None
        );
    }

    /// F2 (c): Deckel offen — nie eine Aktion.
    #[test]
    fn open_lid_never_acts() {
        assert_eq!(lid_action_on_monitor_event(false, action(false), None), None);
        assert_eq!(
            lid_action_on_monitor_event(false, action(true), Some(lid::Action::PanelOff)),
            None
        );
    }

    /// F2 (d): Unveraenderte Lage suspendiert nicht erneut.
    #[test]
    fn unchanged_condition_does_not_suspend_again() {
        assert_eq!(
            lid_action_on_monitor_event(true, action(false), Some(lid::Action::Suspend)),
            None
        );
    }
}
