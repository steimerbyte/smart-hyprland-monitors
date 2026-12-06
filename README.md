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
cargo test           # 143 Unit-Tests; dazu dbus/ 20, lid/ 8, gui/ 7
sh tests/integration.sh   # Integrationstest gegen einen virtuellen Ausgang
```

Abhängigkeiten: `wayland-client`, `wayland-protocols-wlr` (Feature `client`), `serde`,
`serde_json`, `toml`, `libc` (flock via FFI).

## Binaries

| Binary | Zweck |
|---|---|
| `shm` | CLI: `status`, `apply`, `set`, `reload` — über D-Bus, wenn `shmd` läuft |
| `shmd` | Daemon (identisch zu `shm daemon`) |
| `shm-gui` | GTK4-GUI: Anordnungs-Canvas, Einstellungen je Ausgang, Deckel-Policy, Workspace-Liste (nur lesend) |
| `shm-spike` | M0-Spike (`list`, `probe`) auf derselben Bibliothek |

## Betrieb

```sh
install -m755 target/release/shmd target/release/shm ~/.local/bin/
systemctl --user enable --now shmd.service   # WantedBy=graphical-session.target
systemctl --user status shmd.service
shm status                                   # muss "einziger Ausgangs-Client" sagen
```

`shmd` hält den `handle-lid-switch`-Inhibitor und entscheidet selbst: bei geschlossenem
Deckel nur das interne Panel aus (der Ausgang verschwindet, s. u.), wenn ein externer Ausgang
aktiv ist — sonst
Suspend über `SuspendWithFlags(0x10)` (überspringt fremde Inhibitoren, wie
`systemctl suspend -i`). Die Deckel-Aktion wird **auch bei Monitor-Ereignissen neu bewertet**
(`monitoradded`, `monitorremoved`, `focusedmon`): Wird bei geschlossenem Deckel das letzte
externe Kabel gezogen, kommt kein Lid-Ereignis — die Policy greift dann trotzdem, weil der
Daemon den Deckelzustand aus logind (`LidClosed`) liest. Gehandelt wird nur bei geschlossenem
Deckel und nur, wenn die Lage eine andere Aktion verlangt als die zuletzt ausgeführte; ein
unveränderter Zustand suspendiert nicht erneut. Nach jeder angewendeten Änderung startet er
abgesetzt den Hook `~/.local/bin/monitor-sync` (Workspace-Rollen, `plugins-init`); ein anderer
Pfad geht über `SHM_AFTER_APPLY`.

**Der Deckel schaltet den Ausgang ab, er dimmt ihn nicht.** Wird das interne Panel
ausgeschaltet, geht es auf wlr-Ebene auf `enabled = false`: der Ausgang verschwindet dann in
Hyprland — keine Fenster landen dort, der Fokus wandert nicht dorthin, er belegt keinen Platz
im Verbund. DPMS bleibt die Rückfallebene: lässt sich der Ausgang nicht deaktivieren, wird
wenigstens das Bild dunkel geschaltet. Beides wird über das IPC verifiziert und gemeldet.
Umgekehrt gilt: solange der Deckel zu ist, schaltet die Regel-Engine das interne Panel **nicht**
wieder ein — weder B1 noch eine Regel mit `enabled = true`. Der Deckelzustand kommt aus
logind und fließt in den Plan ein. Deckelgetriebene Änderungen erzeugen keinen
Undo-Schnappschuss: `shm undo` nimmt die Benutzerentscheidung zurück, nicht den Deckel.

Super+P (`~/.local/bin/display-mode`) schreibt `[arrange] layout` in der Config und ruft
`shm reload`. Das Skript liegt im Repo unter `packaging/display-mode`; **mehr als drei
schnelle Drücke** (4 Drücke in 2 Sekunden) lösen den Rettungsmodus aus.

## Config

Positionen sind relativ zur linken oberen Ecke des Verbunds: fehlt ein Ausgang, rückt der
Rest nach 0,0. Damit gilt dasselbe Dock-Layout auch ohne Dock.

```toml
# ~/.config/smart-hyprland-monitors/config.toml

[arrange]
layout = "docked"          # "docked" | "internal" (nur internes Panel) | "rescue" (Rettungsmodus)

[lid]
policy = "suspend"         # "suspend" | "ignore" | "lock-suspend"
only_without_external = true

[workspaces]
enabled            = true       # Workspace-Steuerung (Standard: false)
main     = [1, 2, 3, 4, 5, 6, 7, 8, 9]
left     = [11, 12, 13]
right    = [21, 22, 23]
internal = [31, 32, 33]
hide_empty_workspaces    = false  # leere Workspaces bleiben sichtbar (Standard: false)
labels_only_when_occupied = true  # Labels nur bei belegten/aktiven (Standard: true)
max_label_chars          = 0      # 0 = unbegrenzt (Standard: 0)
focused_output_only      = true   # nur der fokussierte Ausgang hebt den aktiven hervor (Standard: true)

[[output]]
make = "LG Electronics"
model = "22EA63"
serial = "0x01010101"      # optional
role = "left"              # optional: main | left | right | internal | eigene Rolle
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
- **Rolle:** `role` ordnet den Ausgang einer Rolle zu. Die Zuordnung läuft über die
  **Identität**, nicht über den Namen — eine Neu-Enumeration (`DP-5` → `DP-7`) ändert
  die Rolle nicht. Ohne `role` greift die bisherige Logik: die Regel greift nach
  Identität, die Position kommt aus der Regel.
- **Unbekannte Felder** werden abgelehnt, mit Dateiname, Regelnummer und der Liste der
  erlaubten Felder.
- Ein Beispiel liegt in `examples/config.toml` (nicht installiert).

### Rollen und Workspaces

Die Rollen sind `main`, `left`, `right` und `internal` (das interne Panel: `eDP*`,
`LVDS*`, `DSI*`). Weitere Rollen sind erlaubt.

**Wer bekommt welche Rolle?** In dieser Reihenfolge:

1. Eine Regel mit `role` beansprucht ihre Rolle — nach Identität.
2. Beanspruchen mehrere Ausgänge dieselbe Rolle, gewinnt der mit der **größten Fläche**;
   die übrigen rutschen in die **nächste Rolle der Reihe** (`left` → `right` → …), bei
   Gleichstand entscheidet der Name.
3. Ohne `role` bekommt `main` der größte **externe** Ausgang (das Panel ist nur dann
   `main`, wenn es gar keinen externen Ausgang gibt — das Undock), danach nimmt das
   Panel `internal`, der Rest die Reihe in der Namensreihenfolge.

**Was passiert mit den Workspaces?** Die Workspaces einer Rolle gehören auf den Ausgang
der Rolle. Der Dienst schreibt die Regel zur Laufzeit (`hl.workspace_rule`) und zieht
bestehende Workspaces nach (`hl.dsp.workspace.move`). Das passiert **von selbst**, wenn
sich die Menge der Ausgänge ändert (Stecker, Dock, Re-Enumeration, Deckel) — **kein
`hyprctl reload`, kein Handgriff**. Geschrieben wird nur, was sich wirklich ändert.

Die Nummerierung kommt aus `[workspaces]`. Fehlt der Abschnitt, gilt dieselbe Vorgabe
(`main` 1–9, `left` 11–13, `right` 21–23, `internal` 31–33) — ein Bestand läuft damit
unverändert. Ein Workspace darf nur zu einer Rolle gehören; die Rollen selbst dürfen
beliebig benannt sein.

**Die Workspace-Steuerung (`shm workspaces`, `shm workspace`).** Ab 0.6.0 steht über D-Bus
und CLI eine interaktive Workspace-Steuerung zur Verfügung — **nur mit `enabled = true`**
im `[workspaces]`-Abschnitt. Ohne den Schalter antworten alle Workspace-Methoden mit
`NotEnabled`, und `shm workspaces` zeigt eine leere Liste. Die Zuordnung Rolle → Workspace
läuft **unabhängig davon** weiter (Abschnitt oben).

`shm workspace <id>` nimmt die **Adresse** des Workspaces — das Hyprland-Feld `address`:
für nummerierte Workspaces die Nummer, auch nach dem Umbenennen (der Name ist dann nur
die Anzeige), für benannte Workspaces der Name, für Special-Workspaces `special:x`.
`shm workspace move <id> <monitor>` verschiebt zur Laufzeit; **der Daemon zieht den
Workspace zurück**, solange die
Rollen-Zuordnung gilt. Haltbar wird eine Verschiebung erst über
`shm workspaces set <rolle> <ids…>`, das die Config schreibt und den Daemon neu lädt.

**Rueckweg auf 0.5.0.** Wer die Workspace-Steuerung wieder entfernen will: die Config
vorher sichern (`cp config.toml config.toml.bak`), dann den **ganzen** `[workspaces]`-
Abschnitt entfernen — `enabled = false` allein reicht **nicht**, denn der Abschnitt
selbst ist 0.5.0 unbekannt und die Config liesse sich sonst nicht mehr laden. Danach die
0.5.0-Binaries zurücksetzen.

**N+1 — ein weiterer Monitor kommt mit.** Ein Ausgang **ohne** passende Regel bekommt
automatisch eine Rolle (die nächste freie in der Reihe), eine **Position am rechten Rand
des Verbunds**, den bevorzugten Modus und Scale 1. Er ist damit benutzbar, ohne dass eine
Zeile Config geändert werden muss. `shm status` kennzeichnet ihn als „automatisch
platziert".

> Die statischen Regeln in `~/.config/hypr/config/workspaces.lua` (Rolle → Name beim
> Config-Load) bleiben als **Startzustand** bestehen. Beide müssen zusammenpassen: die
> gleiche Nummerierung und die gleiche Reihenfolge (`main`, `left`, `right`, `internal`).
> Weil der Dienst die Zuordnung zur Laufzeit schreibt, gewinnt er gegen einen veralteten
> Startzustand — ein `hyprctl reload` ist dafür **nicht** mehr nötig.

## Befehle

```sh
shm status                     # Ausgaenge, Regeln, geplante Aenderungen, Zustandsdatei
shm status --json              # dasselbe maschinenlesbar (Schluessel englisch)
shm apply                      # Regeln jetzt anwenden und verifizieren
shm apply --dry-run            # nur zeigen, was passieren wuerde
shm set DP-5 position=0,1      # einmalig setzen, Config bleibt unveraendert
shm undo                       # letzte angewendete Aenderung zuruecknehmen
shm explain DP-5               # warum ein Ausgang so behandelt wird
shm rescue                     # Rettungsmodus: alle Ausgaenge an, preferred, Scale 1, nebeneinander
shm rescue --json              # dasselbe maschinenlesbar (Ausgaenge, Zielwerte, Abweichung)
shm doctor                     # Sammelpruefung (auch --json)
shmd                           # Daemon

# Workspace-Steuerung (erst mit [workspaces] enabled = true)
shm workspaces                 # Workspaces je Rolle und Ausgang listen
shm workspaces set left 11 12  # Nummern der Rolle in der Config setzen (haltbar)
shm workspace 11               # auf den Workspace wechseln (Adresse: Nummer, Name, special:x)
shm workspace move 11 DP-7     # zur Laufzeit verschieben — der Daemon zieht ihn zurueck
shm workspace special          # den Special-Workspace des fokussierten Ausgangs umschalten
```

Gemeinsame Schalter: `--config PATH`, `--state PATH`, `--bind-version N`,
`--no-selfcheck`, `--json` (für `status` und `doctor`), `--verbose`.

Exit-Codes: `0` alles verifiziert, `1` eine Änderung kam nicht an, `2` Aufruf- oder
Config-Fehler.

### `shm doctor`

Ein Lauf, sechs Prüfungen, je `ok` / `warn` / `fail` mit einem Satz Grund:

| Prüfung | Was geprüft wird |
|---|---|
| `daemon` | `shmd` antwortet auf dem Session-Bus und ist einziger Ausgangs-Client (`GetStatus.other_manager`, also das Ergebnis der Erst-Manager-Prüfung) |
| `foreign-managers` | laufen `kanshi`, `wlr-randr`, `wayland-displays`? |
| `config` | die Config parst, jede Regel hat mindestens eine Identität |
| `lid-inhibitor` | hält jemand einen blockierenden `handle-lid-switch`-Inhibitor (logind, nur lesend) |
| `runtime` | `XDG_RUNTIME_DIR`, Hyprland-IPC-Socket, Zustandsdatei |
| `hyprland` | laufende Version gegen `upstream_tag` aus `versions.toml`; Abweichung = `warn` |

Exit `0` ohne `fail`, `1` mit mindestens einem `fail`, `2` bei Aufruffehlern.
`--json` liefert `{"checks":[{"id","status","reason"}],"failed":n}` — mit `jq` prüfbar:

```sh
shm doctor --json | jq -r '.checks[] | select(.status != "ok") | "\(.id): \(.reason)"'
```

Ohne laufenden Daemon führt `doctor` **keine** eigene Erst-Manager-Probe aus (ein zweiter
Client wäre wirkungslos) — es meldet den fehlenden Daemon und die verdächtigen Prozesse.

### `shm status --json`

Schlüssel englisch, Werte wie in der Textausgabe:

```json
{
  "source": "daemon",
  "manager": "shmd", "version": "0.3.0", "first_manager": true,
  "lid_policy": "suspend", "lid_only_without_external": true,
  "outputs": [{
    "name": "DP-5",
    "identity": {"make": "LG Electronics", "model": "22EA63", "serial": "0x01010101"},
    "rule": "make=LG Electronics model=22EA63",
    "role": "left",
    "auto": false,
    "current": {"enabled": true, "mode": "1920x1080", "refresh": 60.0,
                "position": "0x0", "scale": 1.0, "transform": "90", "vrr": false},
    "desired": { "…": "nur im Daemon-Pfad" },
    "planned": ["position"]
  }],
  "state": {"path": "…/state.json", "present": true, "effective": true,
            "unix_seconds": 1796501023, "undo_available": false},
  "suspected_managers": ["kanshi (PID 4711)"]
}
```

`planned` sind die Abweichungen, die auch die Textausgabe nennt: im Daemon-Pfad die
Feldnamen (`position`, `scale`, …), im direkten Pfad die Meldungen des Plans
(`position 5,7 -> 0,0`). Ohne Daemon kommen `protocol` (angebotene/gebundene Version) und
`blocked` (Grund eines gesperrten Plans) dazu; `first_manager` ist dann der in der
Zustandsdatei vermerkte Wert der letzten Erst-Manager-Prüfung.

`role` ist die Rolle des Ausgangs, `auto` true, wenn der Ausgang **ohne** Regel
automatisch platziert wurde (N+1). Die Textausgabe nennt dieselben Werte in der
Spalte `rolle` — automatisch platzierte Ausgänge als „Rolle: left (automatisch
platziert)".

### `shm rescue`

Der Rettungsmodus für den Fall, dass das Bildschirmbild festgefahren ist: **jeder
angeschlossene Ausgang** wird eingeschaltet, läuft im bevorzugten Modus (native
Auflösung) mit Scale 1, behält seinen Transform (hochkant bleibt hochkant) und wird
**nebeneinander** ab 0,0 gestellt — ohne Überlappung. Die Reihenfolge folgt der aktuellen
x-Position, bei Gleichstand dem Namen; für die Breite zählt die transformierte Größe (ein um
90° gedrehter Monitor belegt Höhe × Breite). Hyprlands `FALLBACK` ist weder Ziel noch
mitgezählt.

```sh
shm rescue            # anwenden und das Ergebnis melden
shm rescue --json     # Ausgaenge, Zielwerte und Abweichung maschinenlesbar
```

Der Zustand wird **haltbar** gemacht: `shm rescue` schreibt `[arrange] layout = "rescue"`
in die Config und lädt neu. Die Regel-Engine kennt `rescue` als Layout — alle Ausgänge an,
`preferred`, Scale 1, nebeneinander — und dreht den Rettungszustand beim nächsten Ereignis
nicht zurück. Von Hand gesetzt ist dasselbe möglich:

```toml
[arrange]
layout = "rescue"
```

Angewendet wird über `shmd`, wenn er läuft, sonst direkt — der Rettungsmodus hilft also
auch, wenn der Daemon klemmt. Verifiziert wird immer über das IPC (`hyprctl monitors -j`):
jeder Ausgang aktiv, Scale 1, kein Überlappen. Abweichungen werden gemeldet, nicht
verschwiegen (Exit `1`).

Ausgelöst wird er über `packaging/display-mode`: **mehr als drei schnelle Drücke** auf
Super+P (4 Drücke innerhalb von 2 Sekunden) — einzelne Drücke toggeln wie bisher zwischen
`docked` und `internal`. Gibt es `shm rescue` noch nicht (älteres `shm`), wird wie gewohnt
getoggt.

### `shm undo`

Vor jedem Anwenden legt der Daemon einen Schnappschuss der betroffenen Ausgänge in
`state.json` ab (`undo`: Zeitstempel und je Ausgang `enabled`, Modus, Refresh, Position,
Scale, Transform, VRR). `shm undo` stellt ihn wieder her und verbraucht ihn — auch, wenn das
Zurücknehmen nicht ankam. Die Config wird nicht angefasst.

- ohne Schnappschuss: klare Meldung, Exit `2`
- Zurücknehmen kam nicht an: Exit `1` mit der Abweichung
- Ausgänge, die nicht mehr angeschlossen sind, werden übersprungen

### `shm explain <ausgang>`

Nennt die gewinnende Regel (die erste passende gewinnt) samt den verglichenen
Identitätsfeldern, alle Regeln, die nicht passten, mit den Feldern, die nicht
übereinstimmten (`model: Ausgang '22EA63' != Regel '22EA62'`), ob der Ausgang intern ist und
was die Deckel-Policy mit ihm macht. Unbekannter Name: Exit `2` mit der Liste der
vorhandenen Ausgänge.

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
`focusedmonv2`, `configreloaded`. Ein `dpms`-Event gibt es in dieser Version nicht — DPMS
steht nur als `dpmsStatus` in `j/monitors`; der Parser nimmt `dpms` trotzdem an. Bei jedem
Ereignis wird der Ist-Zustand neu gelesen und nur angewendet, wenn sich eine Regel vom
Ist-Zustand unterscheidet.

`configreloaded` ist wichtig für die Workspace-Zuordnung: ein Reload baut die
Workspace-Regeln neu auf — die zur Laufzeit geschriebenen sind dabei weg und werden
unmittelbar wieder gesetzt.

## Dynamische Regeln

- **D1 „Rollen folgen den Ausgängen":** Bei jeder Änderung der Ausgangsmenge (Stecker,
  Dock, Re-Enumeration, Deckel) wird die Zuordnung Rolle → Ausgang neu berechnet — über
  die **Identität**, nicht über den Namen. Die Workspaces der Rolle werden zur Laufzeit
  auf den Ausgang der Rolle geschrieben (`hl.workspace_rule`) und vorhandene Workspaces
  werden nachgezogen (`hl.dsp.workspace.move`). **Kein `hyprctl reload`, kein Handgriff.**
  Geschrieben wird nur, was sich wirklich ändert: eine Regel, deren Monitor vom Ziel
  abweicht, und ein Workspace, der auf einem anderen Ausgang liegt. Ein Workspace, den
  Hyprland beim Reload der Config verliert, wird beim nächsten Abgleich neu angelegt.
- **N+1 „Ein weiterer Monitor kommt mit":** Ein Ausgang ohne passende Regel bekommt
  automatisch eine Rolle, eine Position am rechten Rand des Verbunds, den bevorzugten
  Modus und Scale 1 — ohne eine Zeile Config. `shm status` kennzeichnet ihn als
  „automatisch platziert".
- **B1 „Letztes Anzeigegerät bleibt an":** Ist das interne Panel (`eDP*`, `LVDS*`, `DSI*`) das
  einzige angeschlossene Anzeigegerät **mit Regel**, wird `enabled = false` für dieses Panel
  ignoriert — es wird aktiviert. Bei **geschlossenem Deckel** greift B1 nicht: der Deckel hat
  das Panel abgeschaltet, und weder B1 noch eine Regel mit `enabled = true` schalten es wieder
  ein. Der Deckelzustand kommt aus logind und fließt in den Plan ein.
- **B2 „Nie alles aus":** Ein Plan, der keinen Ausgang aktiv ließe, wird nicht angewendet. Er
  meldet das als offene Anforderung (`unmet`) mit Grund („nie alles aus: der Plan würde keinen
  Ausgang aktiv lassen (…)"), `shm apply` endet mit Exit `1`, und am Bildschirm ändert sich
  nichts. Ausgänge ohne Regel bleiben, wie sie sind — ist einer davon an, greift B2 nicht.
- **B3 „Wiederherstellung":** Nach jedem `reconcile()` und bei jedem Monitor-Ereignis prüft
  der Dienst, ob alle Ausgänge, die der letzte **gute** Zustand aktiv hatte, `disabled` sind.
  Dann stellt er diesen Zustand wieder her (`apply_changes`, verifiziert über
  `hyprctl monitors -j`).

  „Gut" heißt: der Eintrag trägt `verified_at` — er wurde nach einem verifizierten Anwenden
  aufgezeichnet. Ein Ausgang, der gerade aus ist, behält seinen letzten guten Eintrag, damit
  der Dienst ihn wiederherstellen kann; ein bewusst ausgeschalteter Ausgang
  (`enabled = false` in der Regel) gilt selbst als guter Zustand und wird nicht wieder
  eingeschaltet.

  **Dunkle Ausgänge blockieren den Restore nicht.** Ein Ausgang, der per DPMS aus ist, aber
  noch `enabled`, kann die Bedingung „alle aus" nie erfüllen — er würde sie sonst dauerhaft
  verhindern. Er zählt deshalb nicht mit; wiederhergestellt wird trotzdem, was der gute
  Zustand aktiv hatte. Ein bereits `disabled` Ausgang bleibt in der Menge, auch wenn Hyprland
  ihn als dunkel meldet. Ist **kein** verbundener Ausgang übrig, der weder dunkel noch
  `FALLBACK` ist, gibt es keinen Restore.

  Bei **geschlossenem Deckel** bleibt das interne Panel aus: der Deckel hat es abgeschaltet,
  der Restore stellt es nicht wieder her.

  Grenzen: kein Restore ohne angeschlossenen Ausgang, ohne aktiven Ausgang in der
  Aufzeichnung, und höchstens ein Restore pro Ereignis. Ein Restore, nach dem kein Ausgang
  zurückkam, wird nicht wiederholt (Meldung im Log). Abweichungen bei `scale`/`vrr` — Hyprland
  rundet die Werte — werden als Fehler gemeldet, sperren aber keine weiteren Restores.

  **Hyprland-Kante:** Schaltet ein fremder Akteur alle echten Ausgänge aus, legt Hyprland
  0.57.2 von sich aus einen Ausgang `FALLBACK` an und hält ihn aktiv; er lässt sich nicht
  ausschalten. `FALLBACK` zählt deshalb nicht als aktiver Ausgang und ist kein
  Wiederherstellungsziel — sonst könnte die Bedingung „alles aus" nie eintreten.

## Verifikation

`succeeded` von Hyprland ist **kein** Erfolgsbeleg (seit 0.57 kommt es immer, `test` ist
ein Stub). `shm apply`, `shm set` und der Daemon prüfen deshalb nach jeder Änderung über
Hyprland-IPC (`j/monitors`), ob die gewünschten Werte angekommen sind, und melden
Abweichungen mit Exit-Code 1.

Über D-Bus reicht die CLI das Ergebnis des Daemons durch: meldet `shmd` einen Fehler
(Plan gesperrt, Änderung nicht angekommen, Restore wirkungslos), endet `shm apply` /
`shm set` mit Exit `1` und einer verständlichen Meldung statt „Regeln angewendet". Hat der
Daemon nichts anzuwenden, sagt die CLI das auch — `Apply` und `Reload` liefern dafür `b`
zurück (`true` = es wurde etwas angewendet).

## Zustandsdatei

`$XDG_STATE_HOME/smart-hyprland-monitors/state.json` (sonst
`~/.local/state/smart-hyprland-monitors/state.json`): Zeitstempel, `effective` aus der
Erst-Manager-Prüfung und pro Ausgang Name, Identität, aktiver Modus, Position, Scale,
Transform, VRR, die geltende Regel und `verified_at` (Zeitpunkt der letzten verifizierten
Anwendung — nur solche Einträge sind ein „guter Zustand" für B3). Dazu `undo`, der
Schnappschuss von vor dem letzten Anwenden. Geschrieben wird atomar (Nebendatei + Rename).
Dateien aus 0.2.0 lesen sich weiter; die neuen Felder fehlen dort einfach.
