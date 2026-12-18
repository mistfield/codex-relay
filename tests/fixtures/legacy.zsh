# Simulate a shell left open during an update.
function codex {
  "$HOME/.local/bin/codex-relay" --accounts-dir "$HOME/.codex-accounts" -- "$@"
}
