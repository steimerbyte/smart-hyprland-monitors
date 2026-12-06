# Wartung: Vertrag mit Hyprland

Das Projekt ist ein Wayland-Client (`zwlr_output_manager_v1`), ein `hyprctl`-Nutzer und ein
logind-Nutzer. Es gibt **keine** Build-Abhängigkeit zu Hyprland — kaputt geht es nur
dadurch, dass sich das Gegenüber ändert. Genau das prüft der Wartungslauf.

## Laufumgebung

Der Agent läuft **nicht** auf der Workstation: kein Hyprland, kein `hyprctl`, keine Sitzung.
Er arbeitet in einem frischen Klon. Nötig sind `git`, `gh`, Rust (stable) und `curl`; für
die GUI zusätzlich GTK4- und libadwaita-Entwicklungspakete.

## Geprüft wird gegen die Paketversion, nicht gegen „GitHub latest"

Maßgeblich ist, was **pacman ausliefert**. `versions.toml` hält diese Version fest; der
Wartungslauf vergleicht sie und prüft bei Abweichung die drei Kanten an den Quellen des
zugehörigen Upstream-Tags.

```sh
# autoritativ auf einem Arch/CachyOS-System
pacman -Si hyprland noctalia | grep -E "Repository|Version"

# überall sonst (kein pacman nötig)
curl -s https://archlinux.org/packages/extra/x86_64/hyprland/json/ | jq -r '.pkgver + "-" + .pkgrel'
curl -s https://archlinux.org/packages/extra/x86_64/noctalia/json/ | jq -r '.pkgver + "-" + .pkgrel'
```

`pkgver` ist die Upstream-Version (`0.57.2` → Tag `v0.57.2`, `5.6.0` → Tag `v5.6.0`),
`pkgrel` ist der Distributions-Build (`-2.1` bei CachyOS, `-2` bei Arch) und für die
Code-Prüfung irrelevant.

**Nie Mirror-Verzeichnisse scrapen.** Das CachyOS-Verzeichnis enthält Altlasten
(`hyprland-1.5.0-2.1`), während pacman 0.57.2 liefert — solche Karteileichen führen zu
falschen Schlüssen. Gefragt wird die Paketdatenbank (pacman) oder die offizielle JSON-API.

## Die drei Kanten, an denen es bricht

| Kante | Code | Gegenüber | Prüfweg |
|---|---|---|---|
| Lua-Dispatcher | `src/engine.rs::dpms_call()` (Rueckfallebene des Deckelpfads) — `hl.dsp.dpms({ monitor = "eDP-1", action = "enable"\|"disable" })` | `src/config/lua/LuaBindings.cpp`, `meta/hl.meta.lua` im Hyprland-Tag | Der Klassiker: `hyprctl dispatch dpms off eDP-1` wird zu `hl.dispatch(dpms off eDP-1)` und ist ein Lua-Syntaxfehler, den Hyprland still verwirft. Nur die Tabellenform wirkt. |
| `hyprctl`-JSON | `src/hypr.rs`, `src/service.rs` — Felder `name`, `width`, `height`, `refreshRate`, `x`, `y`, `transform`, `scale`, `disabled`, `dpmsStatus` | Ausgabe von `hyprctl monitors -j` | Feld umbenannt oder entfernt = Ausgang unsichtbar. |
| Ereignisse | `src/daemon.rs` — `monitoradded`, `monitorremoved`, `focusedmon`, `dpms` | Socket2-Ereignisse von Hyprland | Umbenannt = Daemon reagiert nicht mehr auf Hotplug. |
| `j/monitors all` | `src/hypr.rs::monitors_all()` — nur für B3 (Restore, wenn alles aus ist) | `hyprctl monitors all -j` | Ohne die inaktiven Ausgänge sieht der Dienst „alles aus" nicht. |
| `dpmsStatus` in B3 | `src/engine.rs::all_outputs_off()` — ein Ausgang, der dunkel und noch `enabled` ist (Deckel zu), zählt nicht mit; ein `disabled` Ausgang bleibt in der Menge | `hyprctl monitors all -j`, `dpmsStatus` | `true` heißt an. Fehlt das Feld, gilt der Ausgang als an (`default = "dpms_on"`), sonst fiele B3 still aus. Gemessen 2026-12-05: eDP-1 `dpmsStatus=false` bei geschlossenem Deckel, die externen `true`. |
| logind `LidClosed` | `lid/src/logind.rs::lid_closed()` — einmal gelesen, für die Deckel-Aktion bei Monitor-Ereignissen (`src/daemon.rs::lid_on_monitor_event()`) | `org.freedesktop.login1.Manager` Eigenschaft `LidClosed` | Wird das Property umbenannt oder liefert logind es nicht, bewertet der Daemon den Deckel bei Monitor-Ereignissen nicht neu (Log: „Deckelzustand nicht lesbar") — der Lid-Pfad über `LidWatcher` bleibt. |
| `FALLBACK` | `src/engine.rs::is_fallback()` | Hyprlands eigener Not-Ausgang | Hyprland legt ihn an, sobald alle echten Ausgänge aus sind, und hält ihn aktiv. Fehlt er oder heißt er anders, greift B3 nie bzw. zu früh — im Hyprland-Tag gegenlesen (`src/helpers/Monitor.cpp`). |
| logind `ListInhibitors` | `lid/src/logind.rs::list_inhibitors_on()` — nur lesend, für `shm doctor` | `org.freedesktop.login1.Manager.ListInhibitors` | Signatur `a(ssssu)` (alt) bzw. `a(ssssuu)` (ab systemd 257, mit `pid`); beide werden gelesen. |
| Lua-Dispatcher `hl.workspace_rule` | `src/roles.rs::workspace_rule_call()` — die Workspace-Regel zur Laufzeit | `src/config/lua/bindings/LuaBindingsConfigRules.cpp` (`hlWorkspaceRule`), `meta/hl.meta.lua` im Hyprland-Tag | Die Regel ersetzt nur den Monitor (`mergeLeft` ueberschreibt gesetzte Felder) und stoesst `REFRESH_MONITOR_STATES` an. Ohne `persistent = true` legt Hyprland den Workspace nicht an und zieht keinen nach. |
| Lua-Dispatcher `hl.dsp.workspace.move` | `src/roles.rs::workspace_move_call()` — vorhandene Workspaces nachziehen | `src/config/lua/bindings/LuaBindingsDispatchers.cpp` (`hlWorkspaceMove`), `src/state/workspace/PlacementController.cpp` | `workspace` muss gesetzt sein, sonst wird der **aktive** Workspace verschoben. Ein nicht existierender Workspace meldet „Workspace not found" (Warnung, kein Fehler). Gemessen 2026-12-06: verschiebt einen leeren Workspace. |
| `j/workspaces`, `j/workspacerules` | `src/hypr.rs::workspaces()`, `workspace_rules()` — Ist-Stand und Regeln | `hyprctl workspaces -j`, `hyprctl workspacerules -j` | Ohne diese beiden Kommandos weiss der Dienst nicht, was Hyprland gerade kennt — er schriebe dann bei jedem Ereignis erneut. |
| `configreloaded` | `src/hypr.rs::parse_event()`, `src/daemon.rs` — der Ereignis-Pfad | `src/config/lua/ConfigManager.cpp` (postEvent) | Ein Reload baut die Workspace-Regeln neu auf: die zur Laufzeit geschriebenen sind weg. Ohne dieses Ereignis bliebe die Zuordnung auf dem Stand vor dem Reload. |

Die Ereignisnamen stehen in Hyprland unter `src/events/` (`EventManager` / Hook-System) —
nach einem Tag-Wechsel dort gegenlesen, nicht raten.

## Prüfmatrix (jeder Lauf, ohne Sitzung)

```sh
cargo build --release && cargo test && cargo clippy --all-targets -- -D warnings
for d in dbus lid; do (cd $d && cargo build && cargo test && cargo clippy --all-targets -- -D warnings); done
(cd gui && cargo build --release && cargo test)   # nur mit GTK4/libadwaita
```

`cargo test` deckt Engine, Identität, D-Bus und Deckel-Entscheidung ab; es braucht keine
Sitzung. Dazu kommt `shm doctor`: es prüft Daemon, fremde Manager, Config, logind-Inhibitor,
Laufzeitpfade und die Hyprland-Version in einem Lauf (Exit `0` ohne `fail`, `1` mit `fail`)
und ist damit der erste Griff, wenn auf einer Maschine etwas nicht stimmt.

**Der Rettungsmodus kommt in die Prüfmatrix.** `shm rescue` ist der Notausgang, wenn das
Bild festgefahren ist — er darf nicht selbst defekt sein. Geprüft wird er ohne Daemon
(direkter Pfad) und mit Daemon (über `shmd`):

```sh
shm rescue --json | jq -e '.verified == true'   # 0 = alles angekommen
shm rescue --json | jq -r '.deviations[]'        # Abweichungen, die bleiben
```

Zwei Dinge sind dabei getrennt zu prüfen: **der Zustand** (jeder Ausgang aktiv, Scale 1,
kein Überlappen — über `hyprctl monitors all -j`) und **die Haltbarkeit** (`[arrange]
layout = "rescue"` steht in der Config, sonst dreht die Regel-Engine den Rettungszustand beim
nächsten Ereignis zurück). Der E2E-Lauf prüft beides an virtuellen Ausgängen.

Wenn ein Wayland-Host da ist (auf einem Runner `weston --backend=headless`, sonst die
laufende Sitzung), kommt der E2E-Lauf dazu:

```sh
sh tests/e2e-headless.sh     # 0 = bestanden, 77 = übersprungen, 1 = Fehler
```

Er startet eine private Hyprland-Instanz, legt virtuelle Ausgänge über
`hyprctl output create headless` an und prüft: Daemon sieht die Ausgänge, die Regel wird
**angewendet** (Scale 1.5 steht danach am Ausgang), Hotplug (Abgang und Zugang) wird
erkannt, `shm status --json` liefert valides JSON.

Seit 0.4.0 kommen zwei Prüfungen dazu:

- **Der Ausgang verschwindet, er wird nicht nur dunkel.** `shm set <ausgang> enabled=false`
  geht denselben wlr-Weg wie der Deckelpfad; danach muss der Ausgang in `j/monitors all`
  als `disabled` stehen und in `j/monitors` **fehlen**. `shm undo` bringt ihn zurück.
- **Der Rettungsmodus.** `shm rescue --json` muss `verified == true` liefern (alle Ausgänge
  aktiv, Scale 1, kein Überlappen) und `[arrange] layout = "rescue"` in der Config hinterlassen.
  Ein zweiter Lauf **ohne** `shmd` (der Daemon wird dafür beendet) prüft den direkten Pfad —
  der Rettungsmodus soll auch helfen, wenn der Daemon klemmt.

Seit 0.5.0 kommen vier Prüfungen zur **dynamischen Zuordnung** dazu (D1 und N+1):

- **Die Rolle steht am Ausgang.** `shm status --json` muss für den Ausgang mit der Regel
  `role = "left"` die Rolle `left` nennen.
- **Die Regel steht auf dem Ausgang der Rolle.** `hyprctl workspacerules -j` muss den
  Workspace der Rolle auf dem Ausgang der Rolle zeigen — geprüft wird der **Wert**, nicht
  die Spaltenüberschrift.
- **Der Workspace liegt auf dem Ausgang der Rolle** (`hyprctl workspaces -j`) — und ein
  von Hand verschobener Workspace wird beim nächsten `shm apply` **zurückgezogen**.
- **Die Zuordnung folgt der Ausgangsmenge.** Nach dem Hotplug (ein Ausgang weg, ein
  neuer dazu) muss die Regel der Rolle „main" auf den **neuen** Ausgang zeigen: die
  Zuordnung wird von selbst neu berechnet, ohne Reload.

Die Prüfungen laufen an virtuellen Ausgängen. Für die Rolle zählt dort der **Name**
(`name = "HEADLESS-1"`), weil virtuelle Ausgänge keine make/model/serial melden — die
Identitäts-Zuordnung (Neu-Enumeration) ist nur am echten Ausgang prüfbar und dort
Unit-Test (`src/roles.rs`).

**Der E2E-Lauf fasst den System-Bus nicht an.** Er setzt `DBUS_SYSTEM_BUS_ADDRESS` auf den
privaten Session-Bus von `dbus-run-session`: dort gibt es kein logind, also liest der Daemon
weder den Deckelzustand noch kann er den echten Rechner suspendieren — auch nicht, wenn der
Deckel während des Laufs zuklappt. Die Deckel-Kopplung an Monitor-Ereignisse (F2) ist damit
**nicht** im E2E geprüft, sondern nur im Unit-Test (`src/daemon.rs`).

**Angewendet wird im verschachtelten Betrieb, Hyprland meldet es nur nicht.** Die Änderung
kommt am Ausgang an (`current.scale == 1.5` nach `shm apply`), aber Hyprland 0.57.2 schickt
für die Konfiguration **kein** `succeeded`; `shm apply` meldet dann ehrlich „Nichts
angewendet …" oder den Protokollfehler. Der Test prüft deshalb über das IPC
(`hyprctl monitors -j`), nicht über die Antwort — und meldet FAIL statt SKIP, wenn die
Änderung nicht ankommt. Die GUI-Tests (inkl. `tests/controller.rs` gegen einen Mock auf
privatem Bus) laufen headless, brauchen aber die GTK-Bibliotheken.

## Grenze: was nur die Workstation kann

Diese Punkte sind **nicht** prüfbar ohne echte Sitzung und gehören als offener Punkt in die
Release-Notes, nicht als „getestet" in den Bericht:

- Erst-Manager-Probe (`effect=true`), also ob diese Instanz wirklich der einzige Client ist.
- `hl.dsp.dpms` an einem echten Ausgang, Deckel zu/auf (DPMS + Suspend).
- **Der Deckel am echten Panel:** seit 0.4.0 verschwindet der Ausgang (`enabled = false`),
  nicht nur das Bild. Die Grenze bleibt: DPMS am echten Panel ist nur an einer echten Sitzung
  prüfbar. Zusätzlich zum DPMS wird jetzt aber der **Ausgangszustand** geprüft — `enabled`
  am Ausgang (IPC), nicht nur `dpmsStatus`. Diese Prüfung ist im E2E an virtuellen Ausgängen
  möglich und gehört dort hin; am echten Panel bleibt sie offen.
- Ein Kabel-/Dock-Wechsel mit realen Monitoren (virtueller Hotplug ist im E2E abgedeckt).
- Ob `apply` auf einem **headless Host** (weston) durchgeht: dort ist es ungetestet, im
  verschachtelten Betrieb antwortet Hyprland nicht.
- **Die Zuordnung nach einer echten Neu-Enumeration** (`DP-5` → `DP-7`): die Rolle kommt
  aus der Identität, das ist im Unit-Test (`src/roles.rs`) und am echten Ausgang geprüft —
  ein echter Steckerwechsel ist es nicht.
- **Ein vierter Monitor am echten Ausgang** (N+1): die automatische Platzierung am rechten
  Rand ist Unit-Test; am echten Ausgang ist sie nicht geprüft.

**Die frühere Grenze „die Workspace-Zuordnung braucht einen Reload" ist seit 0.5.0 weg.**
Der Dienst schreibt die Zuordnung zur Laufzeit (`hl.workspace_rule`) und zieht vorhandene
Workspaces nach (`hl.dsp.workspace.move`) — gemessen am 2026-12-06 an einem leeren
Workspace: die Regel wird geschrieben, der Workspace folgt ihr, und ein von Hand
verschobener Workspace wird beim nächsten `shm apply` zurückgezogen. Ein `hyprctl reload`
ist dafür **nicht** mehr nötig; er ist nur der Auslöser, an dem Hyprland die Regeln neu
aufbaut (der Dienst erkennt das am `configreloaded`-Ereignis und setzt sie neu).

## Versionsnummern (SemVer 2.0.0)

Maßgeblich ist <https://semver.org/> (Tom Preston-Werner, CC BY 3.0), Regeln 1–8.
Regel 1 verlangt eine **erklärte öffentliche Schnittstelle** — das sind hier:

- die Schlüssel und die Bedeutung von `~/.config/smart-hyprland-monitors/config.toml`,
- die Befehle und Flags von `shm` / `shmd`,
- die D-Bus-Schnittstelle `org.hyprland.SmartMonitors1` samt Methoden und Signalen,
- das, was `shm status` und `shm-gui` dem Nutzer als Zustand zeigen.

`X.Y.Z` wird nach dem **stärksten** Eingriff der Änderung gewählt, nicht nach der Menge:

| Stufe | Wann | Beispiele | Wer entscheidet |
|---|---|---|---|
| **PATCH** `x.y.Z` | nur Fehler behoben, nichts Neues, nichts geändert (SemVer Regel 6) | Absturz beim Deckel-Zuklappen, `shm status` zeigt die falsche Einheit | der Wartungslauf |
| **MINOR** `x.Y.0` | neue Funktion, rückwärtskompatibel; größerer Umbau; solange `x = 0`, auch jeder Vertragsbruch (SemVer Regeln 4 und 7) | neuer D-Bus-Aufruf, neues Config-Feld, GUI ohne blockierenden UI-Thread | der Wartungslauf |
| **MAJOR** `X.0.0` | nur wenn der Vertrag neu geschnitten wird: viele Dinge gleichzeitig, eine komplett neue Architektur, oder der bewusste Schritt in die Stabilität mit `1.0.0` | Config-Format neu, IPC ausgetauscht | **nur der Owner** |

Regeln für den Lauf:

- Die Stufe folgt dem stärksten Eingriff. Zehn Fehlerbehebungen bleiben PATCH.
- Solange die erste Zahl `0` ist, gilt SemVer Regel 4: das Projekt ist in der
  Entwicklungsphase. `0.Y` trägt neue Funktionen **und** Vertragsbrüche, `Z` bleibt
  Fehlern vorbehalten. Ein Sprung auf `1.0.0` ist eine Entscheidung des Owners.
- Beim Bump bekommen **alle vier** `Cargo.toml` dieselbe Nummer, der Tag ist
  `vX.Y.Z`, die Release-Notes nennen Stufe und Grund in einem Satz. Es gibt keine
  zweite Versionsquelle.
- Ein Bump ohne grünen Lauf (Bauen, Tests, Clippy) ist kein Release, sondern ein Fehler.

## Release

Nur bei vollständig grünem Lauf.

1. Stufe nach dem Abschnitt oben wählen; alle vier `Cargo.toml` auf dieselbe Version.
2. `versions.toml`: `pacman_version` und `upstream_tag` auf die geprüfte Version.
   Eine neue pacman-Version ohne Code-Änderung ist **kein** Release — nur der Eintrag.
3. Commit `Wartung: Hyprland <alt> -> <neu>` bzw. `Fix: <Kante> für Hyprland <version>`.
4. Tag `v<version>`, Release mit `shm`, `shmd`, `SHA256SUMS`; `shm-gui` nur, wenn es auf
   x86_64-Linux gebaut wurde, und dann mit `ldd --version | head -1` in den Notes.
5. Notes: was sich geändert hat, gegen welche Hyprland-Version geprüft, was **nicht**
   geprüft werden konnte.

Kein Release ohne grünen Lauf. Kein `versions.toml`-Bump ohne grünen Lauf.
