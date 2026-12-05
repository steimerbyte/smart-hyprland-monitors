# M0 — Machbarkeits-Spike „Smart Hyprland Monitors" (2026-12-05)

Umgebung: Hyprland 0.57.2 (v0.57.2, Commit 11cbc6c), vier Ausgaenge (eDP-1, HDMI-A-1,
DP-5, DP-6), kanshi 1.9 als systemd-User-Unit, wlr-randr 0.5.0-1.1.

## 1. Protokollversion — und ob wlr-randr daran scheitern kann

- Hyprland bietet `zwlr_output_manager_v1` in **Version 4** an. `shm-spike` bindet 4 und
  bekommt alle vier Heads mit Modi, make/model/serial und `adaptive_sync`.
- Die installierte **wlr-randr 0.5.0 bindet ebenfalls Version 4**
  (`WAYLAND_DEBUG=1 wlr-randr`: `wl_registry.bind(31, "zwlr_output_manager_v1", 4, …)`).
  Sie kann also **nicht** an der Protokollversion scheitern.
- Gegenprobe: `shm-spike --bind-version 1|2|3|4` verhaelt sich in allen vier Faellen
  identisch (immer `succeeded`, nie eine Aenderung).
- wlr-randr 0.5.0 enthaelt Handler fuer `failed` und `cancelled` (Strings „failed to apply
  configuration", „configuration cancelled, please try again" im Binary). Da beim Test des
  Owners nichts ausgegeben wurde, hat Hyprland `succeeded` geschickt — nicht `failed`.

## 2. Anwenden: ja — aber nur ohne kanshi

### Mit laufendem kanshi (vier Laeufe, Bind-Version 4/3/2/1, DP-5 0,0 → 0,1)

- `apply` → `configuration.succeeded`; `manager.done` mit neuer Serial (1222 → 1223).
- **Kein einziges Head-Property-Event**: kein `head[DP-5].position`, kein `transform`,
  kein `scale`, kein `current_mode`.
- `hyprctl monitors -j`: DP-5 bleibt in allen acht Snapshots ueber 2 s auf `0,0`; die
  anderen drei Ausgaenge unveraendert.
- `test` → ebenfalls `succeeded`, ohne Aenderung (Hyprland-Stub, siehe 3.).

### Mit gestopptem kanshi (ein Lauf, 16:46:31–16:46:35, vorher freigegeben)

- `apply` → `succeeded`, `manager.done` mit neuer Serial, **und** Head-Events
  (`head[DP-5].position 0,0`, `head[DP-5].transform 1` — aus `updateMode()`, mit den
  **alten** Werten).
- `hyprctl monitors -j`: **DP-5 0,1** in allen acht Snapshots ueber 2 s
  (T+61 ms … T+1945 ms).
- Ruecknahme → `succeeded`, DP-5 wieder `0,0`; Endzustand exakt der Ausgangszustand.

### Belegkette (`hyprctl monitors -j`, gekuerzt)

| Zeitpunkt | eDP-1 | HDMI-A-1 | DP-5 | DP-6 |
|---|---|---|---|---|
| vorher | 4720,0 t=0 | 1080,0 t=0 | 0,0 t=1 | 3640,0 t=3 |
| nach `apply` (ohne kanshi) | 4720,0 t=0 | 1080,0 t=0 | **0,1** t=1 | 3640,0 t=3 |
| 2 s gehalten (8 Snapshots) | unveraendert | unveraendert | **0,1** t=1 | unveraendert |
| nach Ruecknahme | 4720,0 t=0 | 1080,0 t=0 | 0,0 t=1 | 3640,0 t=3 |
| Ende / nach kanshi-Neustart | 4720,0 t=0 | 1080,0 t=0 | 0,0 t=1 | 3640,0 t=3 |

Mit laufendem kanshi ist jede Zeile identisch zu „vorher" — inklusive 2 s Haltephase.

## 3. Unterschied zu kanshi

Nicht Vollstaendigkeit, nicht Reihenfolge, nicht `test`/`apply`:

- **wlr-randr sendet eine vollstaendige Konfiguration aller Heads** (Quelltext `main.c`,
  `apply_state()` iteriert `wl_list_for_each(head, &state->heads, link)`, setzt
  mode/custom_mode, position, transform, scale; kein `adaptive_sync`). `shm-spike` macht
  dasselbe. Vollstaendig vs. teilweise ist also **nicht** die Ursache.
- **Der Unterschied ist der Zustandsspeicher.** `apply` schreibt pro Manager in
  `COutputManager::m_monitorStates` (`src/protocols/OutputManagement.cpp`, v0.57.2).
  `COutputManagementProtocol::getOutputStateFor()` liefert den **ersten Manager, der einen
  Eintrag fuer den Monitor hat** — `m_managers` ist die Bind-Reihenfolge. kanshi ist
  frueher gebunden und hat Eintraege fuer alle vier Heads, also gewinnt immer sein Zustand;
  der von wlr-randr und `shm-spike` wird nie gelesen.
- `test` ist in Hyprland ein **Stub** (`applyTestConfiguration(true)` → `return true`).
- `succeeded` wird seit 0.57 **immer** verschickt: `ensureMonitorStatus()` leert die
  Warteschlange ueber einen ScopeGuard (`m_events.stateReloaded.emit()`), auch wenn kein
  Monitor angefasst wurde. `succeeded` ist damit **kein** Erfolgsbeleg.
- Nicht erwaehnte Heads sind in Hyprland **kein** Protokollfehler und werden **nicht**
  abgeschaltet (`applyTestConfiguration()` iteriert nur ueber die per `enable_head`
  konfigurierten Heads) — Abweichung vom Protokoll.
- Nach einem erfolgreichen Apply kuendigt Hyprland die neue Position **nicht** per
  Head-Event an: die Events nach dem Apply trugen die alten Werte (`position 0,0`), waehrend
  `hyprctl` schon `0,1` zeigte. Erfolg ist nur durch Ruecklesen feststellbar.

## 4. Traegt der Plan (M1–M6)?

**Ja — mit einer harten Bedingung.** `shmd` muss der **einzige** (oder zumindest der erste)
`wlr-output-management`-Client mit gespeichertem Zustand sein. Ersetzt `shmd` kanshi, ist
genau das erfuellt, und der eine Lauf ohne kanshi hat das Anwenden bewiesen: Position
gesetzt, 2 s gehalten, sauber zurueckgenommen, `succeeded` in beiden Richtungen.

Konsequenzen fuer M1–M6:

- kanshi und `shmd` duerfen **nicht parallel** laufen. Die Migration muss kanshi zuerst
  beenden — und alles, was kanshi aufruft (`~/.local/bin/display-mode`, `lid-display`,
  `monitor-sync`, `kanshi-applied`), muss auf `shm` umgestellt werden, sonst startet es
  kanshi wieder.
- Erfolg nie ueber `succeeded` pruefen, sondern den Head-Zustand zuruecklesen (frischer
  Bind + `done` oder Hyprland-IPC).
- `test` nicht als Vorabpruefung verwenden (Stub).
- Teil-Konfigurationen sind bei Hyprland unkritisch (kein Protokollfehler, keine
  Abschaltung), aber ein zweiter Client kann sich nicht darauf verlassen, angewendet zu
  werden.
- Upstream: `getOutputStateFor()` („first manager wins") ignoriert weitere Clients
  stillschweigend. Ein Upstream-Report ist sinnvoll, fuer den Plan aber nicht noetig.

## 5. Verifikation und Zustand nach dem Lauf

- kanshi aktiv, `kanshictl status` → `Current profile: docked`.
- Alle vier Ausgaenge auf Profilwerten, `hyprctl` und `wlr-randr` identisch:
  eDP-1 4720,0 normal · HDMI-A-1 1080,0 normal · DP-5 0,0 90° · DP-6 3640,0 270°,
  alle `enabled=true`, Scale 1.
- **Moduspruefung:** `wlr-randr --json` liefert fuer alle vier Heads `current_mode: null` —
  der Modus laesst sich damit **nicht** pruefen. Ueber das Protokoll: eDP-1
  1920x1080@89.998 (preferred), HDMI-A-1 2560x1440@143.972 (preferred), DP-5 und DP-6 je
  1920x1080@60.000, aber als **nicht-preferiertes** Modus-Objekt. Das war vor dem Lauf
  schon so (erster `list` um 16:38: DP-5 `preferred=true current=false`) und ein
  `kanshictl reload` aendert es nicht. Ein 640x480-Zustand ist derzeit nicht vorhanden;
  `hyprctl` meldet fuer DP-5 1920x1080@60.00000.
- Keine Nebenwirkungen: `monitor-sync.sig` unveraendert (16:42:40) → kein `hyprctl reload`,
  kein `plugins-init`. Kein Eingriff in `~/.config/kanshi`, `~/.config/hypr`, `~/.local/bin`
  oder systemd-Units; kein `sudo`, keine Systempakete.
- Projektordner `/home/steimer/workspace/hypr-display` (umbenennen nach M0 geplant):
  `Cargo.toml` (Paket `smart-hyprland-monitors`, Binary `shm-spike`), `Cargo.lock`,
  `src/main.rs`, `README.md`, `M0-BERICHT.md`; `PLAN.md` unberuehrt. `cargo build` gruen,
  ohne Root und ohne C-Compiler (`wayland-sys` laedt `libwayland-client.so.1` per dlopen).

## Offen / nicht geprueft

- Gemessen ist **nur eine Eigenschaft**: Position auf DP-5. Abschalten, Modus- und
  Transformationswechsel wurden nicht angewendet; sie laufen im Quelltext ueber denselben
  `applyTestConfiguration()`-Pfad, das ist aber nicht gemessen.
- Der Erst-Manager-Effekt ist quellbelegt und durch den Vergleich mit/ohne kanshi gemessen;
  die Reihenfolge in `m_managers` selbst ist nicht im Log belegt (Hyprland schreibt nach dem
  Start keine eigenen DEBUG-Zeilen in `hyprland.log`).
- wlr-randrs Request-Menge stammt aus dem Quelltext (master), nicht aus einem Wire-Trace
  von 0.5.0; Bind-Version 4 und die Fehlerstrings sind am installierten Binary gemessen.
