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
  short=0 week=22 allowed=true reset=null
  case $mode in
    usage:*) IFS=: read -r label short week reset <<< "$mode" ;;
    five) short=100 ;;
    timed) short=100; reset=${TEST_RESET_AT:?} ;;
    weekly) week=100 ;;
    deny) allowed=false ;;
    guest) account=null ;;
    api) account='{"type":"apiKey"}' ;;
  esac
  while IFS= read -r line; do
    case $line in
      *'"method":"initialize"'*) print -r -- '{"id":1,"result":{}}' ;;
      *'"method":"thread/name/set"'*)
        print -r -- "$line" >> "$HOME/names-$id"
        if [[ -f "$HOME/reject-name" ]]; then
          print -r -- '{"id":2,"error":{"message":"unsupported"}}'
        else
          print -r -- '{"id":2,"result":{}}'
        fi
        exit 0 ;;
      *'"method":"account/login/start"'*)
        [[ "$line" == *'"type":"chatgpt"'* ]] || exit 3
        print -r -- "$id" >> "$HOME/signins"
        url='https://auth.openai.com/oauth/authorize?state=fixture&param=x%2By'
        case ${LOGIN_MODE:-} in
          refused) print -r -- '{"id":2,"error":{"message":"private details"}}'; exit 0 ;;
          bad-url) url='https://auth.openai.com.example.org/fixture' ;;
        esac
        print -r -- '{"id":2,"result":{"type":"chatgpt","loginId":"new","authUrl":"'$url'"}}'
        print -r -- '{"method":"account/login/completed","params":{"loginId":"other","success":true}}'
        case ${LOGIN_MODE:-} in
          hold) printf '{"method":'; continue ;;
          failed) print -r -- '{"method":"account/login/completed","params":{"loginId":"new","success":false,"error":"private details"}}' ;;
          *) print -r -- '{"method":"account/login/completed","params":{"loginId":"new","success":true}}' ;;
        esac
        exit 0 ;;
      *'"method":"account/login/cancel"'*) exit 0 ;;
      *'"method":"account/read"'*) print -r -- '{"id":2,"result":{"account":'$account'}}' ;;
      *'"method":"account/rateLimits/read"'*)
        case "$mode" in
          missing) print -r -- '{"id":3,"result":{}}' ;;
          error) print -r -- '{"id":3,"error":{"message":"offline"}}' ;;
          *) print -r -- '{"id":3,"result":{"ordinaryUsageAllowed":'$allowed',"rateLimits":{"primary":{"usedPercent":'$short',"resetsAt":'$reset'},"secondary":{"usedPercent":'$week'}}}}' ;;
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
