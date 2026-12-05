//! logind ueber D-Bus: Deckelzustand, Inhibitor, Suspend.
//!
//! Alles blockierend (zbus 5 `blocking`), damit der Daemon ohne Async-Runtime auskommt.

use zbus::blocking::connection::Builder;
use zbus::blocking::proxy::PropertyIterator;
use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::OwnedFd;

pub type Result<T, E = zbus::Error> = std::result::Result<T, E>;

const DESTINATION: &str = "org.freedesktop.login1";
const PATH: &str = "/org/freedesktop/login1";
const INTERFACE: &str = "org.freedesktop.login1.Manager";
const LID_CLOSED: &str = "LidClosed";

pub(crate) const WHO: &str = "shmd";
pub(crate) const WHY: &str = "Smart Hyprland Monitors behandelt den Deckel selbst";

/// `SD_LOGIND_SKIP_INHIBITORS` aus `org.freedesktop.login1(5)`: umgeht Inhibitoren vom Typ
/// `block` und `block-weak` (auf `delay` wirkt es nicht).
const SKIP_INHIBITORS: u64 = 1 << 4;

fn proxy(conn: &Connection) -> Result<Proxy<'static>> {
    Proxy::new(conn, DESTINATION, PATH, INTERFACE)
}

fn connect(address: &str) -> Result<Connection> {
    Builder::address(address)?.build()
}

/// Beobachtet `LidClosed` von `org.freedesktop.login1` und meldet Aenderungen.
pub struct LidWatcher {
    proxy: Proxy<'static>,
    changes: PropertyIterator<'static, bool>,
}

impl LidWatcher {
    /// System-Bus.
    pub fn system() -> Result<Self> {
        Self::on(Connection::system()?)
    }

    /// Beliebige Bus-Adresse — fuer Tests gegen einen privaten Bus.
    pub fn at(address: &str) -> Result<Self> {
        Self::on(connect(address)?)
    }

    /// Auf einer bestehenden Verbindung (der Daemon kann eine Verbindung teilen).
    pub fn on(conn: Connection) -> Result<Self> {
        let proxy = proxy(&conn)?;
        // Frueh scheitern, wenn logind oder die Eigenschaft fehlt.
        let _: bool = proxy.get_property(LID_CLOSED)?;
        let changes = proxy.receive_property_changed::<bool>(LID_CLOSED);
        Ok(Self { proxy, changes })
    }

    /// Aktueller Zustand. Der Cache wird durch `PropertiesChanged` von logind aktuell gehalten.
    pub fn lid_closed(&self) -> Result<bool> {
        self.proxy.get_property(LID_CLOSED)
    }

    /// Blockiert bis zur naechsten Meldung und liefert den neuen Wert.
    ///
    /// Der **erste** Aufruf liefert den Zustand, der beim Verbinden galt (zbus liefert den
    /// Startwert als erstes Ereignis); jeder weitere ist eine echte Aenderung. Der Daemon
    /// behandelt jeden Aufruf gleich: `evaluate` mit dem gelieferten Zustand.
    ///
    /// zbus puffert keine Zwischenstaende — wer zwischen zwei Aufrufen langsam ist, bekommt den
    /// jeweils neuesten Wert. Fuer den Deckel ist das unkritisch, weil nur der aktuelle Zustand
    /// zaehlt; wer sicher gehen will, liest nach dem Ereignis `lid_closed()`.
    pub fn next_state(&mut self) -> Result<bool> {
        let changed = self.changes.next().ok_or_else(|| {
            zbus::Error::Failure(
                "Eigenschaftsstrom fuer LidClosed beendet — Verbindung zu logind verloren".into(),
            )
        })?;
        changed.get()
    }
}

/// Aktueller Deckelzustand von logind — einmal gelesen, ohne Ereignisstrom.
///
/// Der Daemon braucht ihn, wenn ein Monitor-Ereignis die Deckel-Lage aendert (Kabel gezogen),
/// ohne dass ein `LidClosed`-Ereignis kommt.
pub fn lid_closed() -> Result<bool> {
    let conn = Connection::system()?;
    proxy(&conn)?.get_property(LID_CLOSED)
}

/// Suspend ueber logind.
pub struct Suspender {
    proxy: Proxy<'static>,
}

impl Suspender {
    /// System-Bus.
    pub fn system() -> Result<Self> {
        Self::on(Connection::system()?)
    }

    /// Beliebige Bus-Adresse — fuer Tests gegen einen privaten Bus.
    pub fn at(address: &str) -> Result<Self> {
        Self::on(connect(address)?)
    }

    /// Auf einer bestehenden Verbindung.
    pub fn on(conn: Connection) -> Result<Self> {
        Ok(Self {
            proxy: proxy(&conn)?,
        })
    }

    /// Entspricht `systemctl suspend -i`.
    ///
    /// Gemessen am 2026-12-05 auf diesem Rechner (systemd 262): `systemctl suspend -i` sendet
    /// `org.freedesktop.login1.Manager.SuspendWithFlags(t flags)` mit `flags = 0x10`;
    /// `systemctl suspend` ohne `-i` sendet dieselbe Methode mit `flags = 0`. Die alte Methode
    /// `Suspend(b interactive)` wird von systemctl nicht mehr benutzt.
    ///
    /// Messweg: eigener `dbus-daemon --session` mit einem Fake-`org.freedesktop.login1`, Aufruf
    /// mit `DBUS_SYSTEM_BUS_ADDRESS=unix:path=…`. Vorher geprueft, dass systemctl die Variable
    /// wirklich nimmt (`systemctl is-system-running` scheiterte am Fake-Bus, der echte System-Bus
    /// antwortete `degraded`) — es wurde kein echter Suspend ausgeloest.
    ///
    /// Bedeutung laut `man org.freedesktop.login1`: `0x10` = `SD_LOGIND_SKIP_INHIBITORS`, umgeht
    /// `block` und `block-weak`. Seit systemd 257 gelten `block`-Inhibitoren auch fuer
    /// privilegierte Aufrufer — ohne dieses Flag wuerde der eigene `handle-lid-switch`-Inhibitor
    /// des Daemons den Suspend verweigern.
    pub fn suspend(&self) -> Result<()> {
        self.proxy.call("SuspendWithFlags", &(SKIP_INHIBITORS,))
    }
}

/// Haelt einen `handle-lid-switch`-Inhibitor im Modus `block`, damit logind den Deckel nicht
/// selbst behandelt.
///
/// **Lebensdauer:** der Inhibitor besteht, solange dieser Wert lebt. Der Daemon muss ihn vom
/// Start bis zum Ende halten; ein `drop` schliesst den Deskriptor und logind gibt den Inhibitor
/// frei.
pub struct LidInhibitor {
    _fd: OwnedFd,
    _conn: Connection,
}

/// Inhibitor auf dem System-Bus holen.
pub fn hold_lid_inhibitor() -> Result<LidInhibitor> {
    hold_lid_inhibitor_on(Connection::system()?)
}

/// Inhibitor auf einer beliebigen Bus-Adresse — fuer Tests gegen einen privaten Bus.
pub fn hold_lid_inhibitor_at(address: &str) -> Result<LidInhibitor> {
    hold_lid_inhibitor_on(connect(address)?)
}

/// Inhibitor auf einer bestehenden Verbindung.
pub fn hold_lid_inhibitor_on(conn: Connection) -> Result<LidInhibitor> {
    let fd: OwnedFd = proxy(&conn)?.call(
        "Inhibit",
        &("handle-lid-switch", WHO, WHY, "block"),
    )?;
    Ok(LidInhibitor {
        _fd: fd,
        _conn: conn,
    })
}

/// Ein Inhibitor, den logind gerade haelt — so, wie `ListInhibitors` ihn meldet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inhibitor {
    pub what: String,
    pub who: String,
    pub why: String,
    pub mode: String,
    pub uid: u32,
}

/// Haelt jemand einen `handle-lid-switch`-Inhibitor im Modus `block`?
///
/// Fuer `shm doctor`: nur lesen, nichts anfordern.
pub fn lid_inhibitor_held(inhibitors: &[Inhibitor]) -> bool {
    inhibitors
        .iter()
        .any(|i| i.what.split_whitespace().any(|w| w == "handle-lid-switch") && i.mode == "block")
}

/// Inhibitoren auf dem System-Bus — nur lesen.
pub fn list_inhibitors() -> Result<Vec<Inhibitor>> {
    list_inhibitors_on(Connection::system()?)
}

/// Inhibitoren auf einer beliebigen Bus-Adresse — fuer Tests gegen einen privaten Bus.
pub fn list_inhibitors_at(address: &str) -> Result<Vec<Inhibitor>> {
    list_inhibitors_on(connect(address)?)
}

/// Inhibitoren auf einer bestehenden Verbindung.
///
/// logind meldet `a(ssssu)` (what, who, why, mode, uid); seit systemd 257 kommt `pid` als
/// sechstes Feld dazu. Beide Formen werden gelesen.
pub fn list_inhibitors_on(conn: Connection) -> Result<Vec<Inhibitor>> {
    let proxy = proxy(&conn)?;
    let raw: Vec<(String, String, String, String, u32, u32)> =
        match proxy.call("ListInhibitors", &()) {
            Ok(raw) => raw,
            Err(_) => {
                let alt: Vec<(String, String, String, String, u32)> =
                    proxy.call("ListInhibitors", &())?;
                alt.into_iter().map(|(what, who, why, mode, uid)| {
                    (what, who, why, mode, uid, 0)
                })
                .collect()
            }
        };
    Ok(raw
        .into_iter()
        .map(|(what, who, why, mode, uid, _pid)| Inhibitor {
            what,
            who,
            why,
            mode,
            uid,
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Call, PrivateBus};
    use crate::{Action, LidPolicy, evaluate};

    #[test]
    fn watcher_reports_the_lid_transition() {
        let bus = PrivateBus::start("watcher");
        let mut watcher = LidWatcher::at(bus.address()).expect("Watcher verbinden");

        assert!(!watcher.lid_closed().expect("Startzustand lesen"));
        // Der erste Aufruf liefert den Zustand, der beim Verbinden galt.
        assert!(!watcher.next_state().expect("Startzustand"));

        bus.set_lid_closed(true);
        assert!(
            watcher.next_state().expect("Aenderung"),
            "LidClosed false -> true muss gemeldet werden"
        );
        assert!(watcher.lid_closed().expect("Zustand nach der Aenderung"));

        bus.set_lid_closed(false);
        assert!(!watcher.next_state().expect("Rueckweg"));
    }

    #[test]
    fn inhibitor_is_requested_for_handle_lid_switch() {
        let bus = PrivateBus::start("inhibitor");
        let inhibitor = hold_lid_inhibitor_at(bus.address()).expect("Inhibitor holen");

        assert_eq!(
            bus.calls(),
            vec![Call::Inhibit {
                what: "handle-lid-switch".into(),
                who: WHO.into(),
                why: WHY.into(),
                mode: "block".into(),
            }]
        );

        // Lebensdauer: der Inhibitor besteht bis zum Drop.
        drop(inhibitor);
    }

    #[test]
    fn list_inhibitors_sees_a_held_lid_inhibitor() {
        let bus = PrivateBus::start("list");
        assert!(
            !lid_inhibitor_held(&list_inhibitors_at(bus.address()).expect("Liste lesen")),
            "ohne Inhibitor haelt niemand den Deckel"
        );

        let _inhibitor = hold_lid_inhibitor_at(bus.address()).expect("Inhibitor holen");
        let inhibitors = list_inhibitors_at(bus.address()).expect("Liste lesen");
        assert_eq!(inhibitors.len(), 1);
        assert_eq!(inhibitors[0].what, "handle-lid-switch");
        assert_eq!(inhibitors[0].who, WHO);
        assert_eq!(inhibitors[0].mode, "block");
        assert!(lid_inhibitor_held(&inhibitors));
    }

    #[test]
    fn only_a_blocking_lid_inhibitor_counts() {
        let make = |what: &str, mode: &str| Inhibitor {
            what: what.into(),
            who: WHO.into(),
            why: WHY.into(),
            mode: mode.into(),
            uid: 1000,
        };
        assert!(lid_inhibitor_held(&[make("handle-lid-switch", "block")]));
        assert!(lid_inhibitor_held(&[make("sleep handle-lid-switch", "block")]));
        assert!(!lid_inhibitor_held(&[make("handle-lid-switch", "delay")]));
        assert!(!lid_inhibitor_held(&[make("sleep", "block")]));
    }

    #[test]
    fn suspend_is_called_only_when_the_policy_demands_it() {
        let bus = PrivateBus::start("suspend");
        let suspender = Suspender::at(bus.address()).expect("Suspender verbinden");

        let mut expected_suspends = 0;
        for policy in [LidPolicy::Ignore, LidPolicy::Suspend, LidPolicy::LockSuspend] {
            for only_without_external in [false, true] {
                for external_active in [false, true] {
                    match evaluate(policy, only_without_external, external_active) {
                        Action::Suspend | Action::LockAndSuspend => {
                            suspender.suspend().expect("Suspend aufrufen");
                            expected_suspends += 1;
                        }
                        Action::Nothing | Action::PanelOff => {}
                    }
                }
            }
        }
        // Ignore suspendiert nie; Suspend und LockSuspend je dreimal (external_active=false, oder
        // die Bedingung ist aus).
        assert_eq!(expected_suspends, 6);

        let calls = bus.calls();
        assert_eq!(
            calls.len(),
            expected_suspends,
            "kein Suspend ohne Policy-Forderung: {calls:?}"
        );
        assert!(
            calls.iter().all(|call| matches!(call, Call::SuspendWithFlags(_))),
            "nur SuspendWithFlags, nie die alte Suspend(b)-Methode: {calls:?}"
        );
        assert!(
            calls.iter().all(|call| matches!(call, Call::SuspendWithFlags(0x10))),
            "flags muessen SD_LOGIND_SKIP_INHIBITORS (0x10) sein — wie `systemctl suspend -i`: {calls:?}"
        );
    }
}
