# M1 — Daemon-Kern `shmd` für Smart Hyprland Monitors (2026-12-05)

Umgebung: Hyprland 0.57.2, vier echte Ausgänge (eDP-1, HDMI-A-1, DP-5, DP-6), kanshi 1.9
aktiv. Projektordner `/home/steimer/workspace/smart-hyprland-monitors`.

## 1. Was gebaut ist

| Teil | Datei | Inhalt |
|---|---|---|
| Config | `src/config.rs` | TOML mit `serde`, `deny_unknown_fields`; Regeln über `name`/`make`/`model`/`serial` (mindestens eines), Eigenschaften `enabled`, `mode`, `refresh`, `position`, `scale`, `transform`, `vrr`; fehlendes Feld = „nicht anfassen"; unbekannte Felder werden mit Dateiname, Regelnummer und erlaubter Feldliste abgelehnt |
| Events | `src/hypr.rs` | `.socket2.sock` (Ereignisse) und `.socket.sock` (`j/monitors`, `j/clients`) |
| Protokoll | `src/wlr.rs` | wlr-output-management-Client: Heads, Modi, vollständige Konfiguration anwenden, Protokollversion ausgeben |
| Engine | `src/engine.rs` | Regel → gewünschter Zustand, Diff gegen den Ist-Zustand, Anwenden, Verifikation über IPC, Erst-Manager-Prüfung, Zustandsaufbau |
| Zustand | `src/state.rs` | `$XDG_STATE_HOME/smart-hyprland-monitors/state.json`, atomar geschrieben (Nebendatei + Rename) |
| CLI | `src/cli.rs` | `shm status`, `shm apply`, `shm set <ausgang> feld=wert…`, `shm daemon`; `shmd` = Daemon; `shm-spike` = M0-Spike auf derselben Bibliothek |

Zusätzlich: `README.md` (M1), `examples/config.toml` (Vorlage, nicht installiert),
`tests/integration.sh`, `M0-BERICHT.md` (unverändert).

### Erst-Manager-Prüfung (Punkt 4 der Aufgabe)

Empirisch geklärt: Hyprland 0.57.2 liest in `getOutputStateFor()` den Zustand des **ersten**
Managers mit Eintrag für den Ausgang (M0-BERICHT.md). Zuverlässig erkannt wird das über die
**Wirkung**, nicht über das Protokoll:

1. Auf einem Ausgang mit Regel (bevorzugt ohne Fenster) Position um +1 px setzen.
2. Zustand über Hyprland-IPC zurücklesen.
3. Änderung sofort zurücknehmen und wieder zurücklesen.

Bleibt die Probe wirkungslos, hält ein anderer Manager die Einträge — die Probe ändert dann
nachweislich nichts (im Live-System mit kanshi: `succeeded` kam, die Position blieb).
Die Meldung nennt die Prüfung und die verdächtigen Prozesse (`kanshi`, `wlr-randr`, `shmd`).

### Zwei Befunde, die von der Aufgabenstellung abweichen

- **Es gibt kein `dpms`-Event.** Hyprland 0.57.2 kennt nur `monitoradded`,
  `monitoraddedv2`, `monitorremoved`, `monitorremovedv2`, `focusedmon`, `focusedmonv2`
  (im Binary geprüft); DPMS steht nur als `dpmsStatus` in `j/monitors`. Der Parser nimmt
  `dpms` trotzdem an, damit ein künftiges Hyprland nichts Neues braucht.
- **`monitorfocused` heißt `focusedmon`** (plus `focusedmonv2`). Beide Formen werden geparst.

Virtuelle Ausgänge (`hyprctl output create headless`) melden **leere** make/model/serial.
Regeln greifen dort über `name` oder — stabiler — über `model = ""`.

## 2. Prüf-Exit-Codes

| Prüfung | Ergebnis |
|---|---|
| `cargo build` | 0, keine Warnungen |
| `cargo test` | 49 Tests, 0 fehlgeschlagen |
| `sh tests/integration.sh` | 0 |
| — T1 `shm apply` (Regel auf virtuellem Ausgang) | 0 |
| — T1 `shm set` (Rücknahme) | 0 |
| — T2 `shm apply` (zweiter Client, Manager gebunden) | 1 (erwartet: Änderung kommt nicht an) |
| — T3/T3b/T4 | Teil des Skripts, alle `OK` |
| `shm help` | 0 |
| `shm status` ohne Config | 2, mit Hinweis „lege sie an oder übergib --config PATH" |
| `shm status --config /dev/null` | 0 |
| `shm set` ohne Argumente | 2 |
| `shm set DP-5 modus=…` (unbekanntes Feld) | 2 |
| `shm set DP-5 make=…` (Identität) | 2 |
| `shm set GIBT-ES-NICHT position=0,0` | 2, nennt die vorhandenen Ausgänge |
| `shm-spike list` | 0 |

## 3. Vorher/Nachher-Belege

Die vier echten Ausgänge, `wlr-randr --json` (Position, Transform, Scale, enabled) — vor dem
Lauf und nach dem Lauf **identisch**:

```
vorher:  DP-5 [0,0] 90 1.000000 true | DP-6 [3640,0] 270 1.000000 true |
         HDMI-A-1 [1080,0] normal 1.000000 true | eDP-1 [4720,0] normal 1.000000 true
nachher: DP-5 [0,0] 90 1.000000 true | DP-6 [3640,0] 270 1.000000 true |
         HDMI-A-1 [1080,0] normal 1.000000 true | eDP-1 [4720,0] normal 1.000000 true
```

`hyprctl monitors -j` (inklusive Modus und Bildwiederholrate) ebenfalls vorher = nachher:
DP-5 1920x1080@60.00000, DP-6 1920x1080@60.00000, HDMI-A-1 2560x1440@143.97200,
eDP-1 1920x1080@89.99800. kanshi: `active`, `Current profile: docked`.

Virtueller Ausgang (nur im Test vorhanden):

| Schritt | Zustand |
|---|---|
| angelegt | `pos [6640,0] transform normal scale 2.000000 enabled true` |
| nach `shm apply` (Regel `name=HEADLESS-n position=[100,200] scale=1`) | `pos [100,200] transform normal scale 1.000000 enabled true` |
| nach `shm set` (Rücknahme) | `pos [6640,0] transform normal scale 2.000000 enabled true` |
| T2: Daemon hält die Einträge | `pos [300,400]`; zweiter Client meldet „wirkungslos", Exit 1, Zustand bleibt `[300,400]` |
| T5: Daemon gestartet, dann Hotplug | `pos [100,200]` nach `monitoradded` |

Erst-Manager-Prüfung im Live-System (kanshi aktiv): `Probe 300,400 -> 300,401
(wirkungslos), Antwort succeeded; Ruecknahme succeeded (verifiziert), wiederhergestellt:
true` — die Probe hat nichts verändert.

Ein Testfehler, den der Lauf aufgedeckt hat: T5 lief zunächst, während der Ausgang aus
T1/T2 noch existierte. Die Regel `model = ""` traf beide, entfernt wurde der falsche, und
ein virtueller Ausgang blieb zurück. Behoben (Aufräumen vor T5, Endprüfung „keine
virtuellen Ausgänge übrig"), danach war der Zustand sauber.

## 4. Was für M2 offen bleibt

- **Deckel und Suspend** sind nicht Teil von M1: kein logind-Inhibitor, kein Lid-Event,
  keine DPMS-Entscheidung, kein `systemctl suspend -i`.
- **Kein Signal-Handling:** SIGTERM beendet den Daemon hart. Der Zustand wird nach jedem
  Anwenden geschrieben, es gibt aber kein geordnetes Herunterfahren.
- **Kein Config-Reload:** die Config wird beim Start gelesen.
- **Kein D-Bus, keine GUI, keine Migration:** kanshi muss vor dem Produktivbetrieb weichen,
  und die Skripte, die es aufrufen (`display-mode`, `lid-display`, `monitor-sync`,
  `kanshi-applied`), müssen auf `shm` umgestellt werden — sonst starten sie kanshi wieder
  und `shmd` ist wieder der zweite Manager.
- **`shm set` ist einmalig:** die nächste Regelanwendung (Daemon, Ereignis) überschreibt es.
- **Modusvergleich** läuft über Breite/Höhe/Bildwiederholrate, nicht über das Modus-Objekt:
  DP-5 und DP-6 laufen auf einem nicht-preferierten Objekt mit identischen Werten und
  lösen so keinen unnötigen Modeset aus.
- **Nicht gemessen:** Abschalten (`enabled = false`) und Moduswechsel über eine Regel. Der
  Pfad ist im Code derselbe wie für Position und Scale, angewendet wurde im Test aber nur
  Position, Scale und Transform.
