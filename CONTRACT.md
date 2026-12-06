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

[workspaces]
enabled              = true       # Workspace-Steuerung (Standard: false)
left  = [11, 12, 13]              # Rollen -> Workspace-Nummern
main  = [1, 2, 3, 4, 5, 6, 7, 8, 9]
right = [21, 22, 23]
internal = [31, 32, 33]
```

Die Felder von `[workspaces]` sind: `enabled` (Standard `false`),
`hide_empty_workspaces` (Standard `false` — leere Workspaces bleiben sichtbar und
wählbar), `labels_only_when_occupied` (Standard `true`), `max_label_chars` (Standard
`0` = unbegrenzt) und `focused_output_only` (Standard `true`). Sie duerfen **nicht**
als Rollenname vorkommen.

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
- `Apply() → (b applied)` — Regeln aus der Config jetzt anwenden; `true`, wenn etwas
  angewendet wurde, `false` wenn die Regeln bereits mit dem Ist-Zustand übereinstimmten
- `Reload() → (b applied)` — Config neu laden; wie `Apply` gemeldet, ob etwas angewendet wurde
- `Undo() → as` — stellt den letzten Schnappschuss wieder her und verbraucht ihn
- `SetLidPolicy(s policy, b only_without_external) → ()` — **nur zur Laufzeit**, wird
  nicht in die Config geschrieben
- `GetStatus() → a{sv}` — `manager`, `otherManager`, `version`, `lidPolicy`,
  `lidOnlyWithoutExternal`, `workspacesEnabled` (**optional**: ein 0.5.0-Daemon kennt
  das Feld nicht; fehlend = `false`)

Workspace-Steuerung — alle hinter `workspaces.enabled`; ohne den Schalter antworten sie
mit `org.hyprland.SmartMonitors1.Error.NotEnabled`:

- `ListWorkspaces() → a{sv}` — Rolle → `{output, order, workspaces: a{sv}[]}`; die
  Reihenfolge der Gruppen steht im `order`-Feld (die Anzeigereihenfolge geht über den
  Draht erhalten). Je Workspace: `address` (Nummer, Name oder `special:x`), `label`,
  `active`, `occupied`, `windows`
- `FocusWorkspace(s address) → (b done)` — auf den Workspace wechseln
- `MoveWorkspace(s address, s monitor) → (b done)` — den Workspace auf einen anderen
  Ausgang verschieben (zur Laufzeit; die Rollen-Synchronisation zieht ihn zurück)
- `ToggleSpecialWorkspace() → (b done)` — den Special-Workspace umschalten
- `RenameWorkspace(s address, s name) → (b done)` — umbenennen; leere Namen sind unzulässig
- `SetRole(s output, s role) → (b done)` — Rolle eines Ausgangs ändern; gezielte
  Textänderung in der Config, dann Reload. Ohne Regel des Ausgangs:
  `Error.Failed("keine Regel fuer diesen Ausgang")`

Signale:

- `OutputsChanged()` — nach jeder angewandten oder erkannten Änderung
- `ConfigChanged()` — nach `Reload` und `SetLidPolicy`

Fehler: `org.freedesktop.DBus.Error.InvalidArgs` für unbekannte Felder,
`org.hyprland.SmartMonitors1.Error.NoSuchOutput` für unbekannte Ausgänge,
`org.hyprland.SmartMonitors1.Error.NotEnabled` ohne `workspaces.enabled = true`.

## CLI — im Daemon-Binary

`shm status` | `shm apply` | `shm set <ausgang> <feld>=<wert>` | `shm lid <policy>`

## Modulgrenzen

- **`lid`** exponiert `LidPolicy`, `Action`, `evaluate(policy, only_without_external,
  external_active) -> Action`, `LidWatcher` (logind-D-Bus, liefert `LidClosed`-Änderungen),
  `Suspender` (logind-Suspend) und `hold_lid_inhibitor()`.
  `Action` ist `Nothing | PanelOff | Suspend | LockAndSuspend`; ausführen muss der Daemon,
  nicht der Crate.
- **`dbus`** exponiert `serve(backend: Arc<dyn Backend>)` und das Trait `Backend`
  (`list_outputs`, `get_output`, `set_output`, `apply`, `undo`, `reload`,
  `set_lid_policy`, `status`, `list_workspaces`, `focus_workspace`, `move_workspace`,
  `toggle_special_workspace`, `rename_workspace`, `set_role`) sowie `Client` für die GUI.
- **`gui`** spricht ausschließlich D-Bus und kennt weder Config noch
  wlr-output-management.
