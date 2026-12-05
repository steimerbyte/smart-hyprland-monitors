//! Der Daemon: D-Bus-Schnittstelle, Hyprland-Ereignisse und Deckel in eigenen Threads.
//!
//! `shmd` muss der **erste** `zwlr_output_manager_v1`-Client sein — Hyprland liest den
//! Zustand des ersten Managers, alle weiteren werden mit `succeeded` abgespeist und
//! bewirken nichts (M0-BERICHT.md).

use std::path::PathBuf;
use std::sync::Arc;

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

pub fn run(opts: Options) -> Result<(), String> {
    let config = Config::load(&opts.config)?;
    let ipc = Ipc::new()?;
    let mut client = Client::connect(opts.verbose, opts.bind_version)?;
    let events = ipc.events()?;

    let effective = if opts.selfcheck {
        client.refresh()?;
        let target = engine::pick_probe_head(&config, &client.heads(), &ipc);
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
            None => None,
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

    {
        let service = service.clone();
        let server = server.clone();
        std::thread::spawn(move || event_loop(&service, &server, events));
    }
    {
        let service = service.clone();
        std::thread::spawn(move || lid_loop(&service));
    }

    eprintln!("shmd: laeuft");
    loop {
        std::thread::park();
    }
}

fn event_loop(service: &Service, server: &dbus::Server, mut events: EventStream) {
    loop {
        match events.next_event() {
            Ok(Some(event)) => {
                let relevant = matches!(
                    event,
                    Event::MonitorAdded(_)
                        | Event::MonitorRemoved(_)
                        | Event::FocusedMon(_)
                        | Event::Dpms(_)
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

fn lid_loop(service: &Service) {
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
            Ok(closed) => lid_change(service, &suspender, closed),
            Err(e) => {
                eprintln!("shmd: Deckel-Ereignis beendet: {e}");
                return;
            }
        }
    }
}

/// Eine Deckel-Meldung ausfuehren — auch beim Start, damit "Deckel zu" den
/// Daemon-Neustart ueberlebt.
fn lid_change(service: &Service, suspender: &lid::Suspender, closed: bool) {
    if !closed {
        eprintln!("shmd: Deckel auf — Panel an");
        if let Err(e) = service.panel(true) {
            eprintln!("shmd: Panel an: {e}");
        }
        return;
    }
    let action = service.lid_action();
    eprintln!("shmd: Deckel zu — {action:?}");
    match action {
        lid::Action::Nothing => {}
        lid::Action::PanelOff => {
            if let Err(e) = service.panel(false) {
                eprintln!("shmd: Panel aus: {e}");
            }
        }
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
