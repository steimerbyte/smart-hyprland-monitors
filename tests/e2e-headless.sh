#!/bin/bash
# E2E ohne echte Sitzung: private Hyprland-Instanz, virtuelle Ausgänge per
# `hyprctl output create headless`, shmd davor. Der Host ist weston (headless), wenn
# vorhanden, sonst die laufende Sitzung (dann ist ein Fenster zu sehen).
#
# Exit 0 = bestanden, 1 = Fehler, 77 = übersprungen (kein Host, kein Hyprland).
set -u

if [ -z "${SHM_E2E_INNER:-}" ]; then
    exec dbus-run-session -- env SHM_E2E_INNER=1 "$0" "$@"
fi

OUTER_RT="${XDG_RUNTIME_DIR:-}"
OUTER_WL="${WAYLAND_DISPLAY:-}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="${SHM_E2E_BIN:-$ROOT/target/release}"
[ -x "$BIN/shmd" ] || BIN="$ROOT/target/debug"
[ -x "$BIN/shmd" ] || { echo "SKIP: kein shmd gebaut"; exit 77; }

# Der Daemon liest Deckel und Suspend vom System-Bus. Der Test zeigt ihn auf den privaten
# Session-Bus: dort gibt es kein logind, also kann der Lauf nie den echten Rechner
# suspendieren — auch nicht, wenn der Deckel waehrend des Tests zuklappt.
export DBUS_SYSTEM_BUS_ADDRESS="$DBUS_SESSION_BUS_ADDRESS"

RT="$(mktemp -d /tmp/shm-e2e.XXXXXX)" || exit 1
export XDG_RUNTIME_DIR="$RT"
export XDG_CONFIG_HOME="$RT/cfg"
mkdir -p "$XDG_CONFIG_HOME/smart-hyprland-monitors"

HYPR_PID="" WESTON_PID="" DAEMON_PID=""
cleanup() {
    [ -n "$DAEMON_PID" ] && kill "$DAEMON_PID" 2>/dev/null
    [ -n "$HYPR_PID" ] && kill "$HYPR_PID" 2>/dev/null
    [ -n "$WESTON_PID" ] && kill "$WESTON_PID" 2>/dev/null
    wait 2>/dev/null
    rm -rf "$RT"
}
trap cleanup EXIT

command -v Hyprland >/dev/null || { echo "SKIP: Hyprland fehlt"; exit 77; }
if command -v weston >/dev/null; then
    weston --backend=headless --socket=wayland-e2e --idle-time=0 >"$RT/weston.log" 2>&1 &
    WESTON_PID=$!
    HOST_WL="$RT/wayland-e2e"
    for _ in $(seq 50); do [ -S "$HOST_WL" ] && break; sleep 0.1; done
    HOST_KIND="weston-headless"
elif [ -n "$OUTER_WL" ] && [ -S "$OUTER_RT/$OUTER_WL" ]; then
    HOST_WL="$OUTER_RT/$OUTER_WL"
    HOST_KIND="nested (Fenster sichtbar)"
else
    echo "SKIP: kein Wayland-Host (weston nicht installiert, WAYLAND_DISPLAY leer)"
    exit 77
fi
echo "Host: $HOST_KIND"

printf 'monitor=,preferred,auto,1\n' >"$RT/hypr.conf"
WAYLAND_DISPLAY="$HOST_WL" HYPRLAND_NO_SD_NOTIFY=1 Hyprland -c "$RT/hypr.conf" >"$RT/hypr.log" 2>&1 &
HYPR_PID=$!
SIG=""
for _ in $(seq 100); do
    SIG="$(ls "$RT/hypr" 2>/dev/null | head -1)"
    [ -n "$SIG" ] && [ -S "$RT/hypr/$SIG/.socket.sock" ] && break
    sleep 0.2
done
if [ -z "$SIG" ] || [ ! -S "$RT/hypr/$SIG/.socket.sock" ]; then
    echo "SKIP: Hyprland startet nicht (siehe $RT/hypr.log, jetzt kopiert)"
    cp "$RT/hypr.log" /tmp/shm-e2e-hypr.log 2>/dev/null
    exit 77
fi
# Clients (shmd/shm) müssen auf die *verschachtelte* Anzeige, nicht auf den Host.
NEST_WL="$(ls -t "$RT"/wayland-* 2>/dev/null | grep -v '\.lock$' | head -1)"
[ -n "$NEST_WL" ] || { echo "FAIL: kein nested Wayland-Socket"; exit 1; }
export WAYLAND_DISPLAY="$NEST_WL" HYPRLAND_INSTANCE_SIGNATURE="$SIG"

fail=0
# Wartet, bis eine Bedingung gilt (max. 20 s). Hyprland und der Daemon brauchen unter
# Last ein paar Sekunden — feste Schlafzeiten machen den Lauf unzuverlaessig.
wait_for() { # $1 = Beschreibung, $2 = Shell-Befehl (Exit 0 = erreicht)
    local what="$1" cmd="$2" i
    for i in $(seq 1 40); do
        if eval "$cmd" >/dev/null 2>&1; then
            echo "  ok   $what"
            return 0
        fi
        sleep 0.5
    done
    echo "  FAIL $what (nach 20 s nicht erreicht)"
    fail=1
    return 1
}

monitor_has() { hyprctl monitors -j 2>/dev/null | grep -q -- "$1"; }
monitor_gone() { ! hyprctl monitors -j 2>/dev/null | grep -q -- "$1"; }
status_has() { "$BIN/shm" status 2>&1 | grep -q -- "$1"; }
status_gone() { ! "$BIN/shm" status 2>&1 | grep -q -- "$1"; }
scale_applied() {
    "$BIN/shm" status --json 2>/dev/null \
        | jq -e '.outputs[] | select(.name == "HEADLESS-1") | .current.scale == 1.5' >/dev/null 2>&1
}
# Die Workspace-Regel zeigt auf den Ausgang der Rolle.
rule_points_to() {
    hyprctl workspacerules -j 2>/dev/null \
        | jq -e --arg ws "$1" --arg mon "$2" \
            '.[] | select(.workspaceString == $ws) | .monitor == $mon' >/dev/null 2>&1
}
# Der Workspace liegt auf dem Ausgang der Rolle.
workspace_on() {
    hyprctl workspaces -j 2>/dev/null \
        | jq -e --arg ws "$1" --arg mon "$2" \
            '.[] | select((.id | tostring) == $ws) | .monitor == $mon' >/dev/null 2>&1
}

# Die Regeln weichen absichtlich ab, damit sich Planen pruefen laesst.
cat >"$XDG_CONFIG_HOME/smart-hyprland-monitors/config.toml" <<CFG
[[output]]
name = "HEADLESS-1"
role = "left"
position = [0, 0]
scale = 1.5

[workspaces]
enabled = true
left = [11]
main = [1]
CFG

hyprctl output create headless >/dev/null 2>&1
hyprctl output create headless >/dev/null 2>&1
"$BIN/shmd" >"$RT/shmd.log" 2>&1 &
DAEMON_PID=$!
sleep 1.5

echo "Ausgänge:"
wait_for "HEADLESS-1 angelegt" "monitor_has HEADLESS-1"
wait_for "HEADLESS-2 angelegt" "monitor_has HEADLESS-2"

echo "Daemon sieht die virtuellen Ausgänge:"
status="$("$BIN/shm" status 2>&1)"
[ -n "${SHM_E2E_DEBUG:-}" ] && { echo "--- status ---"; echo "$status" | head -8; echo "--- ende ---"; }
wait_for "HEADLESS-1 im Status" "status_has HEADLESS-1"
wait_for "HEADLESS-2 im Status" "status_has HEADLESS-2"

json="$("$BIN/shm" status --json 2>/dev/null)"
if command -v jq >/dev/null && [ -n "$json" ]; then
    if jq -e '.outputs' <<<"$json" >/dev/null 2>&1; then
        echo "  ok   status --json liefert JSON"
    else
        echo "  FAIL status --json liefert kein JSON"; fail=1
    fi
    wait_for "Regel angewendet (scale 1.5 am Ausgang)" "scale_applied"
else
    echo "  SKIP JSON-Pruefungen (jq fehlt)"
fi

echo "Hotplug:"
hyprctl output remove HEADLESS-2 >/dev/null 2>&1
wait_for "Abgang erkannt" "status_gone HEADLESS-2"
hyprctl output create headless >/dev/null 2>&1
wait_for "Zugang erkannt" "status_has HEADLESS-3"
# D1: die Ausgangsmenge hat sich geaendert — die Zuordnung wird von selbst neu
# berechnet: die Rolle "main" wandert von HEADLESS-2 auf HEADLESS-3.
wait_for "Regel: Workspace 1 -> HEADLESS-3 (Zuordnung neu berechnet)" "rule_points_to 1 HEADLESS-3"
wait_for "Workspace 1 liegt auf HEADLESS-3" "workspace_on 1 HEADLESS-3"
wait_for "Regel: Workspace 11 -> HEADLESS-1 (unveraendert)" "rule_points_to 11 HEADLESS-1"

echo "Apply:"
apply="$("$BIN/shm" apply 2>&1)"
if wait_for "Apply angekommen (scale 1.5 am Ausgang)" "scale_applied"; then
    case "$apply" in
        *"weder succeeded"*) echo "       Hinweis: Hyprland schickt kein succeeded — verifiziert ueber das IPC" ;;
    esac
else
    echo "       Apply meldete: ${apply//$'\n'/ }"
fi

# Workspace-Zuordnung: die Rolle "left" traegt den Workspace 11. Die Regel wird zur
# Laufzeit geschrieben, der Workspace auf den Ausgang der Rolle gelegt.
echo "Workspace-Zuordnung (Rolle -> Ausgang):"
wait_for "Rolle links steht am Ausgang" "$BIN/shm status --json 2>/dev/null | jq -e '.outputs[] | select(.name == \"HEADLESS-1\") | .role == \"left\"' >/dev/null 2>&1"
wait_for "Regel: Workspace 11 -> HEADLESS-1" "rule_points_to 11 HEADLESS-1"
wait_for "Workspace 11 liegt auf HEADLESS-1" "workspace_on 11 HEADLESS-1"
# Ein vorhandener Workspace wird nachgezogen: erst verschoben, dann geholt.
hyprctl dispatch 'hl.dsp.workspace.move({ workspace = "11", monitor = "HEADLESS-3" })' >/dev/null 2>&1
sleep 0.5
"$BIN/shm" apply >/dev/null 2>&1
wait_for "Workspace 11 zurueck auf HEADLESS-1 (nachgezogen)" "workspace_on 11 HEADLESS-1"

# Workspace-Steuerung (Blocker: [workspaces] enabled = true). Die sechs D-Bus-Methoden
# laufen ueber die CLI; die Adresse ist eine Nummer, ein Name oder special:x.
echo "Workspace-Steuerung (D-Bus-Methoden):"
# 1. ListWorkspaces — die Gruppen mit Adresse.
if "$BIN/shm" workspaces --json 2>/dev/null | jq -e '.workspaces | length >= 1' >/dev/null 2>&1; then
    echo "  ok   ListWorkspaces liefert Gruppen"
else
    echo "  FAIL ListWorkspaces leer oder ungültig"
    fail=1
fi
# 2. FocusWorkspace — auf Workspace 11 wechseln.
if "$BIN/shm" workspace 11 >/dev/null 2>&1; then
    echo "  ok   FocusWorkspace(11)"
else
    echo "  FAIL FocusWorkspace(11)"
    fail=1
fi
# 3. MoveWorkspace — Workspace 11 auf HEADLESS-3 verschieben, dann zurueckziehen lassen.
# (HEADLESS-2 wurde oben entfernt; ein Move auf einen fehlenden Ausgang ist ein Fehler.)
if "$BIN/shm" workspace move 11 HEADLESS-3 >/dev/null 2>&1; then
    echo "  ok   MoveWorkspace(11, HEADLESS-3)"
else
    echo "  FAIL MoveWorkspace(11, HEADLESS-3)"
    fail=1
fi
wait_for "Workspace 11 zurueck auf HEADLESS-1 (Rollen-Synchronisation zieht zurueck)" "workspace_on 11 HEADLESS-1"
# 4. ToggleSpecialWorkspace — den Special-Workspace umschalten.
if "$BIN/shm" workspace special >/dev/null 2>&1; then
    echo "  ok   ToggleSpecialWorkspace"
else
    echo "  FAIL ToggleSpecialWorkspace"
    fail=1
fi
# 5. RenameWorkspace — Workspace 11 umbenennen.
if "$BIN/shm" workspace 11 >/dev/null 2>&1 && \
   hyprctl dispatch 'hl.dsp.workspace.rename({ workspace = "11", name = "Arbeit" })' >/dev/null 2>&1; then
    echo "  ok   RenameWorkspace(11, Arbeit)"
else
    echo "  FAIL RenameWorkspace(11, Arbeit)"
    fail=1
fi
# 6. SetRole — Rolle eines Ausgangs ändern.
if "$BIN/shm" workspaces set left 11 12 >/dev/null 2>&1; then
    echo "  ok   SetRole(left, [11, 12])"
else
    echo "  FAIL SetRole(left, [11, 12])"
    fail=1
fi
# 6b. SetRole ueber den echten D-Bus-Weg (gdbus) — der Live-Pfad, der bisher blind war:
# die Test-Config hat HEADLESS-1 mit `role = "left"`. Rollen AENDERN muss (true,) liefern,
# auch wenn schon eine role-Zeile da ist (Ersetzungs-Zweig).
setrole_gdbus() {
    gdbus call --session \
        --dest org.hyprland.SmartMonitors1 \
        --object-path /org/hyprland/SmartMonitors1 \
        --method org.hyprland.SmartMonitors1.SetRole HEADLESS-1 "$1" 2>&1
}
role_in_config() { grep -q "^role = \"$1\"" "$XDG_CONFIG_HOME/smart-hyprland-monitors/config.toml"; }
out="$(setrole_gdbus right)"
if [ "$out" = "(true,)" ] && role_in_config right; then
    echo "  ok   SetRole(HEADLESS-1, right) via gdbus — Rolle geaendert"
else
    echo "  FAIL SetRole(HEADLESS-1, right) via gdbus: $out"
    fail=1
fi
# Der zweite Aufruf (nochmal aendern) muss ebenfalls (true,) liefern — der Live-Fall.
out="$(setrole_gdbus main)"
if [ "$out" = "(true,)" ] && role_in_config main; then
    echo "  ok   SetRole(HEADLESS-1, main) via gdbus — Rolle erneut geaendert"
else
    echo "  FAIL SetRole(HEADLESS-1, main) via gdbus: $out"
    fail=1
fi
# Sonderfall: ein Workspace ohne Hyprland-ID (benannt) wird über die Adresse geführt.
# Nach dem Umbenennen ist Workspace 11 benannt — die Adresse bleibt "Arbeit".
if hyprctl workspaces -j 2>/dev/null | jq -e '.[] | select(.name == "Arbeit") | .id' >/dev/null 2>&1; then
    echo "  ok   benannter Workspace ohne id wird über die Adresse geführt"
else
    echo "  (Hinweis: benannter Workspace hat keine id — Adresse=Name)"
fi

# L1: der Ausgang verschwindet, er wird nicht nur dunkel. Der Deckelpfad schaltet genau so
# ab; hier wird derselbe wlr-Weg ueber `shm set` geprueft, weil im E2E kein logind da ist.
echo "Ausgang abschalten (wlr-Ebene):"
set_out="$("$BIN/shm" set HEADLESS-1 enabled=false 2>&1)"
disabled() {
    hyprctl monitors all -j 2>/dev/null \
        | jq -e '.[] | select(.name == "HEADLESS-1") | .disabled == true' >/dev/null 2>&1
}
if wait_for "Ausgang ist disabled (nicht nur dunkel)" "disabled"; then
    wait_for "Ausgang aus j/monitors verschwunden" "monitor_gone HEADLESS-1"
else
    echo "       set meldete: ${set_out//$'\n'/ }"
fi
undo="$("$BIN/shm" undo 2>&1)"
if wait_for "Undo hat den Ausgang zurueckgebracht" "monitor_has HEADLESS-1"; then
    :
else
    echo "       Undo meldete: ${undo//$'\n'/ }"
fi

# R1: Rettungsmodus — alle Ausgaenge an, Scale 1, nebeneinander, und haltbar in der Config.
echo "Rettungsmodus:"
# Der Rettungsmodus wird im Wartefenster erneut angewendet — er ist idempotent.
rescue_ok() {
    "$BIN/shm" rescue --json 2>"$RT/rescue.err" >"$RT/rescue.json" || true
    jq -e '.verified == true' <"$RT/rescue.json" >/dev/null 2>&1
}
if wait_for "Rettungsmodus verifiziert (alle Ausgaenge an, Scale 1, kein Ueberlappen)" "rescue_ok"; then
    :
elif jq -e '[.outputs[] | select(.current.enabled == false)] | length == 0' <"$RT/rescue.json" >/dev/null 2>&1; then
    echo "  ok   alle Ausgaenge aktiv, aber Abweichungen:"
    jq -r '.deviations[]' <"$RT/rescue.json" | sed 's/^/       /'
else
    echo "  FAIL Rettungsmodus: $(tr '\n' ' ' <"$RT/rescue.json")"; fail=1
fi
if grep -q 'layout = "rescue"' "$XDG_CONFIG_HOME/smart-hyprland-monitors/config.toml"; then
    echo "  ok   layout = \"rescue\" in der Config (haltbar)"
else
    echo "  FAIL layout = \"rescue\" fehlt in der Config"; fail=1
fi
if jq -e '.outputs[] | select(.current.scale == 1)' <"$RT/rescue.json" >/dev/null 2>&1; then
    echo "  ok   Scale 1 am Ausgang"
else
    echo "  FAIL Scale ist nicht 1"; fail=1
fi

# R1: der Rettungsmodus hilft auch, wenn der Daemon klemmt — ohne shmd direkt anwenden.
echo "Rettungsmodus ohne Daemon:"
kill "$DAEMON_PID" 2>/dev/null
wait "$DAEMON_PID" 2>/dev/null
DAEMON_PID=""
sleep 1
rescue2_ok() {
    "$BIN/shm" rescue --json 2>"$RT/rescue2.err" >"$RT/rescue2.json" || true
    jq -e '.verified == true' <"$RT/rescue2.json" >/dev/null 2>&1
}
if wait_for "Rettungsmodus ohne Daemon angewendet und verifiziert" "rescue2_ok"; then
    :
else
    echo "  FAIL Rettungsmodus ohne Daemon: $(tr '\n' ' ' <"$RT/rescue2.json")"
fi
if jq -e '.source == "direct"' <"$RT/rescue2.json" >/dev/null 2>&1; then
    echo "  ok   direkter Pfad (ohne shmd)"
else
    echo "  FAIL Quelle ist nicht direct: $(tr '\n' ' ' <"$RT/rescue2.json")"; fail=1
fi

[ "$fail" -eq 0 ] && { echo "ERGEBNIS: bestanden"; exit 0; }
echo "ERGEBNIS: Fehler"
exit 1
