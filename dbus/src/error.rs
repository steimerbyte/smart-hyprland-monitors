use zbus::DBusError;
use zbus::message::{Header, Message};
use zbus::names::ErrorName;

const NO_SUCH_OUTPUT: &str = "org.hyprland.SmartMonitors1.Error.NoSuchOutput";
const NO_UNDO: &str = "org.hyprland.SmartMonitors1.Error.NoUndo";
const NOT_ENABLED: &str = "org.hyprland.SmartMonitors1.Error.NotEnabled";
const INVALID_ARGS: &str = "org.freedesktop.DBus.Error.InvalidArgs";
const FAILED: &str = "org.freedesktop.DBus.Error.Failed";

/// Die Meldung, wenn `workspaces.enabled = false` ist — D-Bus und CLI teilen sie.
pub const WORKSPACES_DISABLED: &str =
    "Workspaces-Steuerung ist nicht aktiviert (workspaces.enabled = true setzen)";

/// Fehler des Backends, des Servers und des Clients.
///
/// Die D-Bus-Namen sind Teil des Vertrags: `NoSuchOutput` trägt den eigenen Namen,
/// `InvalidArgs` den von freedesktop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    NoSuchOutput(String),
    /// `Undo` ohne Schnappschuss — der Aufrufer meldet das als Aufruffehler (Exit 2).
    NoUndo(String),
    /// Workspace-Steuerung nicht aktiviert (`workspaces.enabled = false`).
    NotEnabled(String),
    InvalidArgs(String),
    Failed(String),
}

impl Error {
    fn dbus_name(&self) -> &'static str {
        match self {
            Error::NoSuchOutput(_) => NO_SUCH_OUTPUT,
            Error::NoUndo(_) => NO_UNDO,
            Error::NotEnabled(_) => NOT_ENABLED,
            Error::InvalidArgs(_) => INVALID_ARGS,
            Error::Failed(_) => FAILED,
        }
    }

    fn detail(&self) -> &str {
        match self {
            Error::NoSuchOutput(m)
            | Error::NoUndo(m)
            | Error::NotEnabled(m)
            | Error::InvalidArgs(m)
            | Error::Failed(m) => m,
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.dbus_name(), self.detail())
    }
}

impl std::error::Error for Error {}

impl DBusError for Error {
    fn name(&self) -> ErrorName<'_> {
        ErrorName::from_static_str_unchecked(self.dbus_name())
    }

    fn description(&self) -> Option<&str> {
        Some(self.detail())
    }

    fn create_reply(&self, call: &Header<'_>) -> zbus::Result<Message> {
        Message::error(call, self.name())?.build(&(self.detail(),))
    }
}

impl From<zbus::Error> for Error {
    fn from(err: zbus::Error) -> Self {
        let (name, detail) = match &err {
            zbus::Error::MethodError(name, detail, _) => (
                Some(name.as_str().to_string()),
                detail.clone().unwrap_or_default(),
            ),
            zbus::Error::FDO(e) => {
                let e: &zbus::fdo::Error = e.as_ref();
                (
                    Some(DBusError::name(e).as_str().to_string()),
                    DBusError::description(e).unwrap_or_default().to_string(),
                )
            }
            other => (None, other.to_string()),
        };
        match name.as_deref() {
            Some(NO_SUCH_OUTPUT) => Error::NoSuchOutput(detail),
            Some(NO_UNDO) => Error::NoUndo(detail),
            Some(NOT_ENABLED) => Error::NotEnabled(detail),
            Some(INVALID_ARGS) => Error::InvalidArgs(detail),
            _ => Error::Failed(detail),
        }
    }
}
