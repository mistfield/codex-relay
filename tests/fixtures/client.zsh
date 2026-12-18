#!/bin/zsh -f
# A tiny JSON-RPC server and terminal client for offline integration tests.
set -eu
id=1
if [[ -n ${CODEX_HOME:-} ]]; then
  id=${CODEX_HOME:t}
  if [[ $id == <-> ]]; then id=$((id+1)); fi
fi
if [[ "${1:-} ${2:-}" == 'app-server --stdio' ]]; then
  print -r -- "$id" >> "$HOME/probes"
  mode=ok
  if [[ -f "$HOME/probe-$id" ]]; then mode=$(<"$HOME/probe-$id"); fi
  if [[ "$mode" == slow ]]; then exec /bin/sleep 25; fi
  if [[ "$mode" == transient ]]; then print ok > "$HOME/probe-$id"; mode=error; fi
  if [[ -n ${PROBE_DELAY:-} ]]; then /bin/sleep "$PROBE_DELAY"; fi
  account='{"type":"chatgpt","email":"test'$id'@example.org","planType":"plus"}'
  short=0 week=22 allowed=true
  case $mode in
    five) short=100 ;;
    weekly) week=100 ;;
    deny) allowed=false ;;
    guest) account=null ;;
    api) account='{"type":"apiKey"}' ;;
  esac
  while IFS= read -r line; do
    case $line in
      *'"method":"initialize"'*) print -r -- '{"id":1,"result":{}}' ;;
      *'"method":"account/read"'*) print -r -- '{"id":2,"result":{"account":'$account'}}' ;;
      *'"method":"account/rateLimits/read"'*)
        case "$mode" in
          missing) print -r -- '{"id":3,"result":{}}' ;;
          error) print -r -- '{"id":3,"error":{"message":"offline"}}' ;;
          *) print -r -- '{"id":3,"result":{"ordinaryUsageAllowed":'$allowed',"rateLimits":{"primary":{"usedPercent":'$short'},"secondary":{"usedPercent":'$week'}}}}' ;;
        esac
        exit 0 ;;
    esac
  done
  exit 0
fi

print -r -- "$id" >> "$HOME/launches"
printf '%s\0' "$PWD" "$@" > "$HOME/args-$id"
if [[ -e "$HOME/emit-$id" ]]; then
  destination=$(<"$HOME/emit-$id")
  /bin/cat "$HOME/records-$id" >> "$destination"
fi
if [[ -f "$HOME/interrupt-$id" ]]; then
  printf '\e[?1049h\e[?25l\e[?2026h'
  exec /bin/sleep 20
fi
if [[ -n ${TERMINAL_CLIENT:-} && -z ${INLINE_CLIENT:-} ]]; then
  printf '\e[?1049h\e[HCLIENT %s\e[?1049l' "$id"
else
  print -r -- "CLIENT $id"
fi
if [[ -n ${HOLD:-} ]]; then
  for i in {1..500}; do
    [[ ! -e "$HOME/release" ]] || break
    /bin/sleep 0.02
  done
fi
if [[ "${1:-} ${2:-}" == 'app-server daemon' ]]; then exit "${DAEMON_EXIT:-0}"; fi
exit "${CLIENT_EXIT:-0}"
