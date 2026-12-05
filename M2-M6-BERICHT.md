# M2–M6 — Fertigstellung und Migration

Stand 2026-12-05. Alle sechs Meilensteine sind umgesetzt; `shmd` läuft als User-Dienst und
ist **einziger** `zwlr_output_manager_v1`-Client. kanshi, `lid-display`, `monitor-sync`
als kanshi-`exec`, `kanshi-applied`, `display-mode` (kanshi-Fassung) und
`hyprland-lid-inhibit.service` sind außer Betrieb.

## Was je Meilenstein entstanden ist

| M | Umfang | Ort | Tests |
|---|---|---|---|
| M1 | Config, Ausgangs-Identität, Engine (Plan/Apply/Verify), Zustandsdatei, IPC, Ereignisse | `src/{config,wlr,hypr,engine,state,cli}.rs` | 54 |
| M2 | Deckel: logind-Watcher, Policy-Auswertung, `SuspendWithFlags(0x10)`, Inhibitor | `lid/` | 6 |
| M3 | CLI `shm status / apply / set / reload`; über D-Bus, wenn `shmd` läuft | `src/cli.rs` | (in M1) |
| M4 | GUI `shm-gui`: Ausgangsliste, Anordnungs-Canvas mit Snap, Einstellungen je Ausgang, Deckel-Policy, Statuszeile | `gui/` | 4 |
| M5 | D-Bus `org.hyprland.SmartMonitors1` (List/Get/Set/Apply/Reload/SetLidPolicy/GetStatus + Signale) | `dbus/` | 13 |
| M6 | Migration: User-Unit `shmd.service`, Config, `display-mode` neu, Hyprland-Config entkernt | `~/.config`, `~/.local/bin` | Handprobe |

Testbilanz: `cargo test` im Wurzelprojekt **54**, `dbus/` **13**, `lid/` **6**, `gui/` **4**.

## M6 — der Schnitt

1. `kanshi.service` und `hyprland-lid-inhibit.service`: `disable --now`.
2. `shmd.service` (User, `PartOf/After=graphical-session.target`, `Restart=always`) aktiviert.
3. `~/.config/smart-hyprland-monitors/config.toml` mit den vier echten Ausgängen
   (Identität über make/model/serial, DP-5 mit explizitem `1920x1080@60`).
4. `~/.local/bin/display-mode` neu: schreibt `[arrange] layout = "docked" | "internal"`
   in die Config und ruft `shm reload`. Kein kanshi-Profil mehr, kein Watchdog.
5. `~/.config/hypr/config/lid.lua` ist leer (Kommentar), der `switch:Lid Switch`-Bind und
   der `lid-display`-Autostart sind entfernt — `shmd` beobachtet logind selbst.
6. Nach jeder angewendeten Änderung ruft `shmd` den Hook `~/.local/bin/monitor-sync`
   (abgesetzt, nicht blockierend) — Workspace-Rollen und `plugins-init` wie zuvor.

### Neu gegenüber kanshi

- **Positionen sind relativ zur linken oberen Ecke des Verbunds.** Fällt ein Ausgang weg,
  rückt der Rest nach 0,0; dasselbe Dock-Layout gilt damit auch ohne Dock (vorher drei
  kanshi-Profile `docked`/`mobil`/`intern`).
- **`arrange.layout = "internal"`** ersetzt das generierte kanshi-Profil `nur_intern`:
  externe Ausgänge aus, internes Panel nach 0,0.
- **Ein Dienst** statt kanshi + zwei Hilfsskripte + Inhibitor-Unit + `systemctl restart`.

## Verifikation (jeweils mit Befehl)

| Prüfung | Befehl | Ergebnis |
|---|---|---|
| Erst-Manager | `journalctl --user -u shmd` | `Probe 4720,0 -> 4720,1 (wirksam)`, `wiederhergestellt: true` |
| Layout unverändert | `wlr-randr --json` | DP-5 `0,0` t90 · HDMI-A-1 `1080,0` · DP-6 `3640,0` t270 · eDP-1 `4720,0` |
| Status über D-Bus | `shm status` | „einziger Ausgangs-Client", keine Abweichung |
| Schreiben über D-Bus | virtueller Head: `hyprctl output create headless` + `shm set HEADLESS-8 position=100,200` | Position real `100,200`, nach `output remove` ohne Spur |
| Umschalten | `display-mode intern` → `alle` | intern: nur `eDP-1` @ `0,0`; zurück: alle vier wie vorher |
| Hook | `stat /run/user/1000/monitor-sync.sig` | mtime springt beim Umschalten (Reload lief) |
| Deckel-Inhibitor | `systemd-inhibit --list` | `shmd … handle-lid-switch … block` |
| GUI am echten Daemon | `shm-gui`, `grim` | Kopfzeile „shmd 0.1.0 — einziger Ausgangs-Client · Deckel: suspend", alle vier Ausgänge, Canvas zeigt den Verbund |

## Nicht geprüft

- **Echtes Deckel-Ereignis** (zuklappen → DPMS bzw. Suspend): würde sperren oder
  suspendieren. Die Entscheidungslogik ist in `lid/` mit 6 Tests abgedeckt, das Ausführen
  nicht.
- **Suspend-Pfad** (`SuspendWithFlags(0x10)`): ungetestet, weil er die Sitzung anhält.
- **Physisches Hotplug** (Kabel ziehen): nicht ausgelöst; dieselbe Engine-Strecke ist über
  `internal` (Ausgänge aus + Verschiebung) und den virtuellen Head belegt.
- **Mausklick in der GUI**: `ydotool mousemove` bewegt den Zeiger auf dieser Sitzung nicht,
  `hyprctl` hat keinen Mover. Der Knopf ruft `controller.apply()`/`reload()` — derselbe
  Pfad, den `gui/tests/controller.rs` (Mock) und `shm reload` (echter Daemon) abdecken.

## Bekannte Grenzen

- D-Bus-Handler laufen auf dem zbus-Dispatch-Thread: ein laufendes `Apply` blockiert
  weitere Aufrufe bis zum Ende (1–3 s je Ausgang).
- `engine::plan` ändert nur Ausgänge mit Regel; fremde Ausgänge bleiben unangetastet
  (ein bewusst angesteckter Monitor wird nicht weggeräumt).
- `display-mode` schreibt die Config-Zeile per `sed`; ein von Hand umbenannter Schlüssel
  bricht das Umschalten (dann `notify-send`-Fehler, Layout bleibt).

## Rückweg

```sh
# shmd aus, kanshi + Inhibitor wieder an
systemctl --user disable --now shmd.service
systemctl --user enable --now kanshi.service hyprland-lid-inhibit.service
# Hyprland: Bind + Autostart zurück
#   config/lid.lua: hl.bind("switch:Lid Switch", hl.dsp.exec_cmd("$HOME/.local/bin/lid-display"), { locked = true })
#   autostart.lua:  hl.exec_cmd("$HOME/.local/bin/lid-display")
hyprctl reload
```

`~/.config/kanshi/config`, `~/.local/bin/{kanshi-applied,lid-display}` und beide Units sind
unverändert vorhanden. `monitor-sync` und `plugins-init` werden weiter gebraucht.
