#!/bin/zsh
# Starts, stops or checks target/macos/EternalMonitor.app in the logged-in
# GUI session, from any shell (including one in launchd's Background
# session, through scripts/gui-run.sh).
#
#   packaging/macos/run-app.sh try      build the app (build-app.sh) and start it
#   packaging/macos/run-app.sh quit     quit it, then say whether everything it made is gone
#   packaging/macos/run-app.sh gone     only say that, after another way to quit
#
#   packaging/macos/run-app.sh start    open the app (LaunchServices, so its own grants apply)
#   packaging/macos/run-app.sh stop     SIGTERM: the window closes and the host's teardown runs
#   packaging/macos/run-app.sh status   its PID, settings and the end of its log
#
# Only the process running this bundle's executable is ever signalled.
set -euo pipefail
here=${0:A:h}
app=${EM_APP:-${here:h:h}/target/macos/EternalMonitor.app}
app=${app:A}
exe=$app/Contents/MacOS/EternalMonitor
data=$HOME/Library/Application\ Support/EternalMonitor

# PIDs whose executable is this bundle's.
app_pids() {
  ps -axo pid=,command= | while read -r pid command; do
    [[ $command == "$exe" || $command == "$exe "* ]] && echo $pid
  done
  return 0
}

latest_log() {
  local logs=("$data"/logs/*.log(Nom))
  print -r -- ${logs[1]:-}
}

show_status() {
  local pids log
  pids=($(app_pids))
  if (( ${#pids} )); then echo "running: pid ${pids[*]}"; else echo "not running"; fi
  if [[ -f $data/settings.json ]]; then
    # A settings file without the key is from before there was a second screen.
    case $(plutil -extract mac_second_screen raw -o - "$data/settings.json" 2>/dev/null) in
      true) echo "second screen: on" ;;
      *) echo "second screen: off" ;;
    esac
  else
    echo "second screen: on (no settings yet)"
  fi
  log=$(latest_log)
  [[ -n $log ]] && { echo "log: $log"; tail -n 15 "$log"; }
  return 0
}

# What the app leaves only when it didn't quit properly: 0 when all is gone.
show_gone() {
  local left=0 pids screens port log
  say() { if [[ $1 == gone ]]; then echo "  gone   $2"; else echo "  LEFT   $2"; left=1; fi }
  pids=($(app_pids))
  if (( ${#pids} )); then say left "the app, pid ${pids[*]}"; else say gone "the app"; fi
  # Its virtual display's vendor (host/src/virtual_display/mod.rs).
  screens=$(system_profiler SPDisplaysDataType -json)
  if [[ $screens == *'"_spdisplays_display-vendor-id" : "454d"'* ]]; then
    say left "the second screen"
  else
    say gone "the second screen"
  fi
  port=$(lsof -nP -iUDP:9876 -t 2>/dev/null | tr '\n' ' ') || true
  if [[ -n $port ]]; then say left "the stream port, held by pid $port"; else say gone "the stream port"; fi
  log=$(latest_log)
  if [[ -z $log ]]; then
    echo "  no log to read"
  elif [[ $(grep -c "EternalMonitor shutting down" "$log") -gt 0 ]]; then
    echo "  yes    a proper end in the log"
  else
    echo "  NO     proper end in the log: $log"
    left=1
  fi
  echo "screens now:"
  print -r -- "$screens" | sed -n 's/^ *"_name" : "\(.*\)".*/  \1/p; s/^ *"_spdisplays_resolution" : "\(.*\)".*/    \1/p'
  return $left
}

case ${1:-status} in
  try)
    "$0" stop
    "$here/build-app.sh"
    "$0" start
    ;;
  quit)
    clean=0
    "$0" stop > /dev/null || clean=1
    show_gone || clean=1
    exit $clean
    ;;
  gone) show_gone ;;
  start)
    [[ -d $app ]] || { echo "build it first: $here/build-app.sh" >&2; exit 1; }
    if [[ -n $(app_pids) ]]; then
      echo "already running: pid $(app_pids | tr '\n' ' ')"
      exit 0
    fi
    "$here/scripts/gui-run.sh" --timeout 30 -- /usr/bin/open "$app"
    for _ in {1..50}; do [[ -n $(app_pids) ]] && break; sleep 0.2; done
    sleep 3
    show_status
    ;;
  stop)
    pids=($(app_pids))
    (( ${#pids} )) || { echo "not running"; exit 0; }
    kill -TERM $pids
    for _ in {1..150}; do [[ -z $(app_pids) ]] && break; sleep 0.1; done
    if [[ -n $(app_pids) ]]; then
      echo "still running 15 s after SIGTERM; stopping pid ${pids[*]}" >&2
      kill -KILL $pids 2>/dev/null || true
      exit 1
    fi
    echo "stopped"
    show_status
    ;;
  status) show_status ;;
  *) echo "usage: run-app.sh try|quit|gone|start|stop|status" >&2; exit 64 ;;
esac
