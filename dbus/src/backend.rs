use crate::error::Error;

/// Zustand eines Ausgangs: entweder was die Regel will (`desired`) oder was der
/// Compositor wirklich anlegt (`current`).
#[derive(Debug, Clone, PartialEq)]
pub struct OutputState {
    pub enabled: bool,
    /// `"1920x1080"` — ohne Refresh.
    pub mode: String,
    /// Hz.
    pub refresh: f64,
    /// `"0x0"`.
    pub position: String,
    pub scale: f64,
    /// `normal|90|180|270|flipped|flipped-90|flipped-180|flipped-270`.
    pub transform: String,
    pub vrr: bool,
}

/// Ein Ausgang, wie er über D-Bus übertragen wird.
#[derive(Debug, Clone, PartialEq)]
pub struct Output {
    pub name: String,
    /// `"<make> <model> <serial>"` — darüber identifiziert die Config den Ausgang.
    pub description: String,
    pub make: String,
    pub model: String,
    pub serial: String,
    /// Sollwerte: was die Regel für diesen Ausgang will.
    pub desired: OutputState,
    /// Istwerte: was der Compositor wirklich anlegt.
    pub current: OutputState,
}

/// Teilmenge der Sollwerte für `SetOutput`; `None` heißt „nicht anfassen".
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OutputPatch {
    pub enabled: Option<bool>,
    pub mode: Option<String>,
    pub refresh: Option<f64>,
    pub position: Option<String>,
    pub scale: Option<f64>,
    pub transform: Option<String>,
    pub vrr: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub manager: String,
    pub other_manager: bool,
    pub version: String,
    /// `ignore|suspend|lock-suspend` — damit die GUI den Ist-Zustand zeigen kann.
    pub lid_policy: String,
    pub lid_only_without_external: bool,
    /// Ist die interaktive Workspace-Steuerung aktiv (`workspaces.enabled`)?
    pub workspaces_enabled: bool,
}

/// Ein Workspace in der Ansicht (wie in `ListWorkspaces` übertragen).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceEntry {
    /// Die Adresse für Selector und Lua-Calls: eine Nummer („11"), ein Name
    /// („Arbeit") oder „special:x". Die verlässliche Kennung — benannte und
    /// Special-Workspaces haben keine Hyprland-ID.
    pub address: String,
    /// Anzeigename: der Name des Workspaces, sonst die Nummer; leer, wenn
    /// `labels_only_when_occupied` und der Workspace weder belegt noch aktiv ist.
    pub label: String,
    pub active: bool,
    pub occupied: bool,
    /// Anzahl offener Fenster.
    pub windows: u32,
}

/// Die Workspaces eines Ausgangs, nach seiner Rolle gruppiert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceGroup {
    /// Die Rolle, die diesen Ausgang trägt (`main`, `left`, …).
    pub role: String,
    /// Der Ausgangsname.
    pub output: String,
    pub workspaces: Vec<WorkspaceEntry>,
}

/// Implementiert der Daemon; der Server hier kennt keine Ausgangslogik.
pub trait Backend: Send + Sync + 'static {
    fn list_outputs(&self) -> Result<Vec<Output>, Error>;
    fn get_output(&self, name: &str) -> Result<Output, Error>;
    fn set_output(&self, name: &str, patch: OutputPatch) -> Result<(), Error>;
    /// `true`, wenn dabei etwas angewendet wurde — `false` heisst: die Regeln stimmen
    /// bereits mit dem Ist-Zustand überein.
    fn apply(&self) -> Result<bool, Error>;
    /// Stellt den letzten Schnappschuss wieder her und verbraucht ihn.
    /// `Error::NoUndo`, wenn es keinen gibt; die Zeilen nennen, was zurückgenommen wurde.
    fn undo(&self) -> Result<Vec<String>, Error>;
    /// Wie [`Backend::apply`], nach dem Neuladen der Config.
    fn reload(&self) -> Result<bool, Error>;
    fn set_lid_policy(&self, policy: &str, only_without_external: bool) -> Result<(), Error>;
    fn status(&self) -> Status;

    // Workspace-Steuerung — alle hinter `workspaces.enabled`; ohne den Schalter
    // antwortet der Server mit `Error::NotEnabled`.

    /// Die Workspaces je Rolle und Ausgang (wie `shm workspaces`).
    fn list_workspaces(&self) -> Result<Vec<WorkspaceGroup>, Error>;
    /// Wechsle auf den Workspace — auf seinem eigenen Ausgang. `address` ist die
    /// Kennung („11", „Arbeit", „special:x").
    fn focus_workspace(&self, address: &str) -> Result<bool, Error>;
    /// Verschiebe den Workspace auf einen anderen Ausgang.
    fn move_workspace(&self, address: &str, monitor: &str) -> Result<bool, Error>;
    /// Den Special-Workspace des fokussierten Ausgangs umschalten.
    fn toggle_special_workspace(&self) -> Result<bool, Error>;
    /// Benenne einen Workspace um; leere Namen sind nicht erlaubt.
    fn rename_workspace(&self, address: &str, name: &str) -> Result<bool, Error>;
    /// Rolle eines Ausgangs ändern — gezielte Textaenderung in der Config, dann Reload.
    /// Fehlt die Regel des Ausgangs: `Error::Failed("keine Regel fuer diesen Ausgang")`.
    fn set_role(&self, output: &str, role: &str) -> Result<bool, Error>;
}
