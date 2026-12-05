# Smart Hyprland Monitors — Schnittstellen-Vertrag (2026-12-05)

Verbindlich für alle Crates. Jeder Crate schreibt **nur in sein eigenes Verzeichnis**; die
Integration in den Daemon macht der Koordinator, nicht die einzelnen Crates.

## Verzeichnisse

| Verzeichnis | Inhalt | Eigentümer |
|---|---|---|
| `src/`, `Cargo.toml` (Wurzel) | Daemon-Kern `shmd` | M1 |
| `lid/` | Deckel- und Suspend-Logik | M2 |
| `dbus/` | D-Bus-Server und Client-Bibliothek | M5 |
| `gui/` | GTK4-GUI `shm-gui` | M4 |

Jeder Crate ist ein **eigenes Cargo-Projekt mit eigener `Cargo.toml`** und kein
Workspace-Member, damit parallele Arbeit keine Konflikte in der Wurzel-`Cargo.toml`
erzeugt. Zusammengeführt wird am Ende.

## Config — `~/.config/smart-hyprland-monitors/config.toml`

```toml
[outputs."LG Electronics 22EA63 0x01010101"]
enabled   = true
mode      = "1920x1080"     # ohne Refresh
refresh   = 60.0            # Hz, optional
position  = "0x0"
scale     = 1.0
transform = "normal"        # normal|90|180|270|flipped|flipped-90|flipped-180|flipped-270
vrr       = false

[lid]
policy               = "suspend"   # ignore|suspend|lock-suspend
only_without_external = true       # suspend nur, wenn kein externer Ausgang aktiv ist

[arrange]
unknown = "auto"                  # auto|keep
```

Regeln: fehlende Felder bedeuten „nicht anfassen"; unbekannte Felder sind ein Fehler beim
Laden mit Dateiname und Zeilennummer. Ausgänge werden über `"<make> <model> <serial>"`
identifiziert — die Beschreibung, die Hyprland und wlr-output-management liefern.

## Zustand — `$XDG_STATE_HOME/smart-hyprland-monitors/state.json`

```json
{
  "outputs": {
    "LG Electronics 22EA63 0x01010101": {
      "enabled": true, "mode": "1920x1080", "refresh": 60.0,
      "position": "0x0", "scale": 1.0, "transform": "normal", "vrr": false
    }
  },
  "updatedAt": 1796483297000
}
```

## D-Bus — `org.hyprland.SmartMonitors1` (Session-Bus), Pfad `/org/hyprland/SmartMonitors1`

Methoden:

- `ListOutputs() → a{sv}[]` — je Ausgang: `name`, `description`, `make`, `model`,
  `serial`, `enabled`, `mode`, `refresh`, `position`, `scale`, `transform`, `vrr`,
  `current` (was wirklich anliegt, aus dem Ausgangsstatus des Compositors)
- `GetOutput(s name) → a{sv}`
- `SetOutput(s name, a{sv} fields) → ()` — einmalig setzen, Config nicht ändern
- `Apply() → ()` — Regeln aus der Config jetzt anwenden
- `Reload() → ()` — Config neu laden
- `SetLidPolicy(s policy, b only_without_external) → ()`
- `GetStatus() → a{sv}` — `{"manager": "shmd", "otherManager": false, "version": "0.1.0"}`

Signale:

- `OutputsChanged()` — nach jeder angewandten oder erkannten Änderung
- `ConfigChanged()` — nach `Reload` und `SetLidPolicy`

Fehler: `org.freedesktop.DBus.Error.InvalidArgs` für unbekannte Felder,
`org.hyprland.SmartMonitors1.Error.NoSuchOutput` für unbekannte Ausgänge.

## CLI — im Daemon-Binary

`shm status` | `shm apply` | `shm set <ausgang> <feld>=<wert>` | `shm lid <policy>`

## Modulgrenzen

- **`lid`** exponiert `LidPolicy`, `Action`, `evaluate(policy, only_without_external,
  external_active) -> Action`, `LidWatcher` (logind-D-Bus, liefert `LidClosed`-Änderungen),
  `Suspender` (logind-Suspend) und `hold_lid_inhibitor()`.
  `Action` ist `Nothing | PanelOff | Suspend | LockAndSuspend`; ausführen muss der Daemon,
  nicht der Crate.
- **`dbus`** exponiert `serve(backend: Arc<dyn Backend>)` und das Trait `Backend`
  (`list_outputs`, `get_output`, `set_output`, `apply`, `reload`, `set_lid_policy`,
  `status`) sowie `Client` für die GUI.
- **`gui`** spricht ausschließlich D-Bus und kennt weder Config noch
  wlr-output-management.
