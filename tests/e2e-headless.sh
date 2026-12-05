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
check() { if grep -q -- "$2" <<<"$1"; then echo "  ok   $3"; else echo "  FAIL $3"; fail=1; fi; }

# Die Regeln weichen absichtlich ab, damit sich Planen pruefen laesst.
cat >"$XDG_CONFIG_HOME/smart-hyprland-monitors/config.toml" <<CFG
[[output]]
name = "HEADLESS-1"
position = [0, 0]
scale = 1.5
CFG

hyprctl output create headless >/dev/null 2>&1
hyprctl output create headless >/dev/null 2>&1
"$BIN/shmd" >"$RT/shmd.log" 2>&1 &
DAEMON_PID=$!
sleep 1.5

echo "Ausgänge:"
out="$(hyprctl monitors -j 2>/dev/null)"
check "$out" "HEADLESS-1" "HEADLESS-1 angelegt"
check "$out" "HEADLESS-2" "HEADLESS-2 angelegt"

echo "Daemon sieht die virtuellen Ausgänge:"
status="$("$BIN/shm" status 2>&1)"
[ -n "${SHM_E2E_DEBUG:-}" ] && { echo "--- status ---"; echo "$status" | head -8; echo "--- ende ---"; }
check "$status" "HEADLESS-1" "HEADLESS-1 im Status"
check "$status" "HEADLESS-2" "HEADLESS-2 im Status"

json="$("$BIN/shm" status --json 2>/dev/null)"
if command -v jq >/dev/null && [ -n "$json" ]; then
    if jq -e '.outputs' <<<"$json" >/dev/null 2>&1; then
        echo "  ok   status --json liefert JSON"
    else
        echo "  FAIL status --json liefert kein JSON"; fail=1
    fi
    if jq -e '.outputs[] | select(.name == "HEADLESS-1") | .current.scale == 1.5' <<<"$json" >/dev/null 2>&1; then
        echo "  ok   Regel angewendet (scale 1.5 am Ausgang)"
    else
        echo "  FAIL Regel nicht angewendet (scale != 1.5)"; fail=1
    fi
else
    echo "  SKIP JSON-Pruefungen (jq fehlt)"
fi

echo "Hotplug:"
hyprctl output remove HEADLESS-2 >/dev/null 2>&1
sleep 1
status="$("$BIN/shm" status 2>&1)"
if grep -q "HEADLESS-2" <<<"$status"; then
    echo "  FAIL Abgang nicht erkannt"; fail=1
else
    echo "  ok   Abgang erkannt"
fi
hyprctl output create headless >/dev/null 2>&1
sleep 1
status="$("$BIN/shm" status 2>&1)"
check "$status" "HEADLESS-3" "Zugang erkannt"

echo "Apply:"
apply="$("$BIN/shm" apply 2>&1)"
json2="$("$BIN/shm" status --json 2>/dev/null)"
if jq -e '.outputs[] | select(.name == "HEADLESS-1") | .current.scale == 1.5' <<<"$json2" >/dev/null 2>&1; then
    echo "  ok   Apply angekommen (scale 1.5 am Ausgang)"
    case "$apply" in
        *"weder succeeded"*) echo "       Hinweis: Hyprland schickt kein succeeded — verifiziert ueber das IPC" ;;
    esac
else
    echo "  FAIL Apply nicht angekommen: ${apply//$'\n'/ }"; fail=1
fi

[ "$fail" -eq 0 ] && { echo "ERGEBNIS: bestanden"; exit 0; }
echo "ERGEBNIS: Fehler"
exit 1
