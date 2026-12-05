# Smart Hyprland Monitors

`shmd` wendet Regeln aus `~/.config/smart-hyprland-monitors/config.toml` über
wlr-output-management an, beobachtet Hyprland-Ereignisse, behandelt den Deckel über
logind und stellt den Zustand unter `org.hyprland.SmartMonitors1` auf dem Session-Bus
bereit. Er ist der **einzige** Ausgangs-Client — Hyprland liest nur den ersten Manager;
ein zweiter bekommt `succeeded` und ändert nichts.

Ersetzt kanshi, `lid-display`, `monitor-sync` als kanshi-`exec`, `kanshi-applied`,
`display-mode` (kanshi-Fassung) und `hyprland-lid-inhibit.service`. Die Migration, die
Prüfungen und der Rückweg stehen in `M2-M6-BERICHT.md`, die Belege aus der Machbarkeit in
`M0-BERICHT.md`.

## Bauen

```sh
cargo build          # ohne Root, ohne C-Compiler; libwayland wird per dlopen geladen
cargo test           # 54 Unit-Tests; dazu dbus/ 13, lid/ 6, gui/ 6
sh tests/integration.sh   # Integrationstest gegen einen virtuellen Ausgang
```

Abhängigkeiten: `wayland-client`, `wayland-protocols-wlr` (Feature `client`), `serde`,
`serde_json`, `toml`.

## Binaries

| Binary | Zweck |
|---|---|
| `shm` | CLI: `status`, `apply`, `set`, `reload` — über D-Bus, wenn `shmd` läuft |
| `shmd` | Daemon (identisch zu `shm daemon`) |
| `shm-gui` | GTK4-GUI: Anordnungs-Canvas, Einstellungen je Ausgang, Deckel-Policy |
| `shm-spike` | M0-Spike (`list`, `probe`) auf derselben Bibliothek |

## Betrieb

```sh
install -m755 target/release/shmd target/release/shm ~/.local/bin/
systemctl --user enable --now shmd.service   # WantedBy=graphical-session.target
systemctl --user status shmd.service
shm status                                   # muss "einziger Ausgangs-Client" sagen
```

`shmd` hält den `handle-lid-switch`-Inhibitor und entscheidet selbst: bei geschlossenem
Deckel nur das interne Panel per DPMS aus, wenn ein externer Ausgang aktiv ist — sonst
Suspend über `SuspendWithFlags(0x10)` (überspringt fremde Inhibitoren, wie
`systemctl suspend -i`). Nach jeder angewendeten Änderung startet er abgesetzt den Hook
`~/.local/bin/monitor-sync` (Workspace-Rollen, `plugins-init`); ein anderer Pfad geht über
`SHM_AFTER_APPLY`.

Super+P (`~/.local/bin/display-mode`) schreibt `[arrange] layout` in der Config und ruft
`shm reload`.

## Config

Positionen sind relativ zur linken oberen Ecke des Verbunds: fehlt ein Ausgang, rückt der
Rest nach 0,0. Damit gilt dasselbe Dock-Layout auch ohne Dock.

```toml
# ~/.config/smart-hyprland-monitors/config.toml

[arrange]
layout = "docked"          # "docked" | "internal" (nur internes Panel)

[lid]
policy = "suspend"         # "suspend" | "ignore" | "lock-suspend"
only_without_external = true

[[output]]
make = "LG Electronics"
model = "22EA63"
serial = "0x01010101"      # optional
position = [0, 0]
transform = 90             # 0 | 90 | 180 | 270 oder "normal" / "flipped-90" …
scale = 1
mode = "1920x1080"         # oder "preferred"
refresh = 60               # nur zusammen mit mode
vrr = false
enabled = true
```

- **Identität:** `name`, `make`, `model`, `serial` — mindestens eines muss gesetzt sein,
  alle gesetzten Felder müssen exakt übereinstimmen. Die erste passende Regel gewinnt.
  `name` ist nur für virtuelle Ausgänge gedacht (`hyprctl output create` meldet leere
  make/model/serial); bei echten Ausgängen ist der Name nach einem Re-Plug nicht stabil.
  `model = ""` trifft genau die Ausgänge ohne Modell, also virtuelle.
- **Eigenschaften:** `enabled`, `mode`, `refresh`, `position`, `scale`, `transform`,
  `vrr`. Ein fehlendes Feld heißt „nicht anfassen".
- **Unbekannte Felder** werden abgelehnt, mit Dateiname, Regelnummer und der Liste der
  erlaubten Felder.
- Ein Beispiel liegt in `examples/config.toml` (nicht installiert).

## Befehle

```sh
shm status                     # Ausgänge, Regeln, geplante Änderungen, Zustandsdatei
shm apply                      # Regeln jetzt anwenden und verifizieren
shm apply --dry-run            # nur zeigen, was passieren würde
shm set DP-5 position=0,1      # einmalig setzen, Config bleibt unverändert
shmd                           # Daemon
```

Gemeinsame Schalter: `--config PATH`, `--state PATH`, `--bind-version N`,
`--no-selfcheck`, `--verbose`.

Exit-Codes: `0` alles verifiziert, `1` eine Änderung kam nicht an, `2` Aufruf- oder
Config-Fehler.

## Erst-Manager-Prüfung

Hyprland 0.57.2 liest in `getOutputStateFor()` den Zustand des **ersten** Managers, der
einen Eintrag für den Ausgang hält. Läuft kanshi, ist das kanshi — Anwenden bleibt dann
wirkungslos, obwohl Hyprland `succeeded` schickt (M0-BERICHT.md).

`shmd` und `shm apply` prüfen das beim Start: sie setzen auf einem Ausgang mit Regel eine
minimale Positionsänderung (+1 px), lesen den Zustand über Hyprland-IPC zurück und nehmen
die Änderung sofort wieder zurück. Bleibt sie wirkungslos, ist ein anderer Manager im
Spiel; die Probe ändert dann nachweislich nichts. Die Meldung nennt die Prüfung und die
verdächtigen Prozesse (`kanshi`, `wlr-randr`, `shmd`).

Geprüft wird ein Ausgang mit Regel, bevorzugt ohne Fenster. Ohne Regel wird nicht geprüft
(`--no-selfcheck` überspringt die Prüfung).

## Ereignisse

Beobachtet werden die Ereignisse, die Hyprland 0.57.2 tatsächlich schickt:
`monitoradded`, `monitoraddedv2`, `monitorremoved`, `monitorremovedv2`, `focusedmon`,
`focusedmonv2`. Ein `dpms`-Event gibt es in dieser Version nicht — DPMS steht nur als
`dpmsStatus` in `j/monitors`; der Parser nimmt `dpms` trotzdem an. Bei jedem Ereignis wird
der Ist-Zustand neu gelesen und nur angewendet, wenn sich eine Regel vom Ist-Zustand
unterscheidet.

## Verifikation

`succeeded` von Hyprland ist **kein** Erfolgsbeleg (seit 0.57 kommt es immer, `test` ist
ein Stub). `shm apply`, `shm set` und der Daemon prüfen deshalb nach jeder Änderung über
Hyprland-IPC (`j/monitors`), ob die gewünschten Werte angekommen sind, und melden
Abweichungen mit Exit-Code 1.

## Zustandsdatei

`$XDG_STATE_HOME/smart-hyprland-monitors/state.json` (sonst
`~/.local/state/smart-hyprland-monitors/state.json`): Zeitstempel, `effective` aus der
Erst-Manager-Prüfung und pro Ausgang Name, Identität, aktiver Modus, Position, Scale,
Transform, VRR und die geltende Regel. Geschrieben wird atomar (Nebendatei + Rename).
