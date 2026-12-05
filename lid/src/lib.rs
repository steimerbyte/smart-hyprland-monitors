//! Deckel- und Suspend-Logik fuer Smart Hyprland Monitors (M2).
//!
//! Dieser Crate entscheidet, was beim Deckel passiert, und kapselt die beiden logind-Aufrufe
//! (Inhibitor, Suspend). **Ausgefuehrt wird nichts**: `evaluate` liefert eine [`Action`], die der
//! Daemon umsetzt (`PanelOff` = DPMS am internen Panel ueber Hyprland-IPC).
//!
//! Die D-Bus-Seite ist bewusst **blockierend** (zbus 5 `blocking`), damit der Daemon keinen
//! Async-Runtime braucht. Der Zustand kommt immer aus logind, nie aus `/proc`.

mod logind;

#[cfg(test)]
mod fake;

pub use logind::{
    Inhibitor, LidInhibitor, LidWatcher, Suspender, hold_lid_inhibitor, hold_lid_inhibitor_at,
    hold_lid_inhibitor_on, lid_closed, lid_inhibitor_held, list_inhibitors, list_inhibitors_at,
    list_inhibitors_on,
};

/// Was der Deckel tun soll. Die Config-Werte dazu sind `ignore`, `suspend`, `lock-suspend`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LidPolicy {
    Ignore,
    Suspend,
    LockSuspend,
}

/// Was der Daemon tun soll. Ausfuehren ist nicht Aufgabe dieses Crates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Nothing,
    /// Nur das interne Panel abschalten (DPMS) — der Deckel ist zu, es wird weitergearbeitet.
    PanelOff,
    Suspend,
    LockAndSuspend,
}

/// Entscheidung fuer einen Deckel-Zustandswechsel.
///
/// `only_without_external` ist die Config-Bedingung „suspend nur, wenn kein externer Ausgang
/// aktiv ist"; `external_active` ist der aktuelle Zustand aus dem Compositor.
///
/// - `Ignore`: logind behandelt den Deckel nicht (der Daemon haelt den Inhibitor), also passiert
///   nichts — auch das Panel bleibt an.
/// - `only_without_external && external_active`: nicht suspendieren, nur das interne Panel
///   abschalten. Das ist der Fall, den der Owner ausdruecklich verlangt hat.
/// - sonst: suspendieren bzw. vorher sperren.
pub fn evaluate(policy: LidPolicy, only_without_external: bool, external_active: bool) -> Action {
    if policy == LidPolicy::Ignore {
        return Action::Nothing;
    }
    if only_without_external && external_active {
        return Action::PanelOff;
    }
    match policy {
        LidPolicy::LockSuspend => Action::LockAndSuspend,
        _ => Action::Suspend,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Alle 3 Policies x 2 x 2 — die Faelle, die der Owner ausdruecklich verlangt hat.
    #[test]
    fn evaluate_covers_every_combination() {
        let cases = [
            // policy, only_without_external, external_active, expected
            (LidPolicy::Ignore, false, false, Action::Nothing),
            (LidPolicy::Ignore, false, true, Action::Nothing),
            (LidPolicy::Ignore, true, false, Action::Nothing),
            (LidPolicy::Ignore, true, true, Action::Nothing),
            (LidPolicy::Suspend, false, false, Action::Suspend),
            (LidPolicy::Suspend, false, true, Action::Suspend),
            (LidPolicy::Suspend, true, false, Action::Suspend),
            (LidPolicy::Suspend, true, true, Action::PanelOff),
            (LidPolicy::LockSuspend, false, false, Action::LockAndSuspend),
            (LidPolicy::LockSuspend, false, true, Action::LockAndSuspend),
            (LidPolicy::LockSuspend, true, false, Action::LockAndSuspend),
            (LidPolicy::LockSuspend, true, true, Action::PanelOff),
        ];
        for (policy, only_without_external, external_active, expected) in cases {
            assert_eq!(
                evaluate(policy, only_without_external, external_active),
                expected,
                "policy={policy:?} only_without_external={only_without_external} external_active={external_active}"
            );
        }
    }

    /// Die Zusage aus dem Auftrag: bei gesetzter Bedingung wird nie suspendiert, solange ein
    /// externer Ausgang aktiv ist.
    #[test]
    fn never_suspends_with_an_active_external_output_when_the_condition_is_set() {
        for policy in [LidPolicy::Suspend, LidPolicy::LockSuspend] {
            assert_eq!(evaluate(policy, true, true), Action::PanelOff);
        }
    }

    /// Ohne die Bedingung entscheidet nur die Policy.
    #[test]
    fn condition_off_means_the_policy_alone_decides() {
        for external_active in [false, true] {
            assert_eq!(evaluate(LidPolicy::Suspend, false, external_active), Action::Suspend);
            assert_eq!(
                evaluate(LidPolicy::LockSuspend, false, external_active),
                Action::LockAndSuspend
            );
        }
    }
}
