# Simulate a shell left open during an update.
function codex {
  if [[ "$1" == acc && "$2" == list ]]; then
    "$HOME/.local/bin/codex-acc-ls" --accounts-dir "$HOME/.codex-accounts" "${@:3}"
  else
    "$HOME/.local/bin/codex-relay" --accounts-dir "$HOME/.codex-accounts" -- "$@"
  fi
}
