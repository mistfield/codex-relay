# Codex Relay

[Русский](README.ru.md) · [Quick start](#quick-start) · [Commands](#commands) · [Configuration](#configuration)

**A Rust launcher for [Codex CLI](https://github.com/openai/codex) on macOS.** Open a project by name, find a conversation across your local profiles and see which profile is free before you start.

![A Kitty window titled codex · 2 · web. A green moon marks active sleep protection. The second line changes from checking accounts to switching 2 → 3.](docs/status.svg)

The window title carries the profile and project. While Relay checks availability or waits in the queue, the clock keeps moving on the same line. A switch replaces that line for a moment. When Codex opens, the status disappears and your scrollback stays intact.

## Quick start

You need macOS, zsh, Git, [Rust 1.90 or later](https://www.rust-lang.org/tools/install) with Cargo, and the Codex CLI. Rust is only needed to build and update Relay.

```sh
git clone https://github.com/mistfield/codex-relay.git
cd codex-relay
./install.sh
source "$HOME/.local/bin/codex-relay.zsh"
codex --demo
```

The four-second demo runs offline. In Kitty, watch the title change from `codex · 2 · web` to `codex · 3 · web` as the second line switches. The demo leaves your accounts and power settings alone.

For your first sign-in, run `command codex login`. If you already use Codex, try `codex acc list`. Add this line to `~/.zshrc` to enable Relay in new tabs.

```sh
source "$HOME/.local/bin/codex-relay.zsh"
```

The installer copies one binary and the shell function to `~/.local/lib/codex-relay`, then creates links in `~/.local/bin`. You can move the checkout afterwards. The original CLI remains available through `command codex`.

## Commands

| What you want to do | Command |
| --- | --- |
| Start in this folder with an available profile | `codex` |
| Browse conversations for this folder and its subfolders | `codex resume` |
| Continue the most recent one | `codex resume --last` |
| Search all projects | `codex resume --all` |
| Open a conversation by ID or exact title | `codex resume "Fix the build"` |
| See limits and open windows | `codex acc list` |
| Create a local profile and sign in through Codex | `codex acc add work` |
| Choose a profile for launch | `codex work` or `codex 2` |
| Sign in to a profile again | `codex acc login work` |
| Archive an idle profile and its local history | `codex acc rm work` |
| Check sleep protection | `codex nosleep status` |
| Show help or the Relay version | `codex acc help` or `codex --relay-version` |

### Find a conversation

Press `/` in `codex resume` and enter part of a title, ID or profile name. Press `Enter` to apply the filter. Use `↑` and `↓` to select a row, then `Enter` to open it. `OPEN` marks a conversation in another window. A `↳` marks a continuation.

The picker reads local history. Relay checks availability only after you choose a conversation. If every eligible profile is busy or at its limit, press `y` to wait or `Enter` to leave. `Ctrl+C` cancels a queued launch.

### Read the limits view

![Four example profiles in codex acc list. Profile 1 is busy, 2 is at its five-hour limit, and 3 and 4 are ready.](docs/accounts.svg)

Profile `1` is working on `web`. Profile `2` has 18 minutes to go before its five-hour window resets. `Next → 3` is the current candidate for a fresh launch. Relay checks it again before starting the client.

| Key | Action |
| --- | --- |
| `Tab` | Switch between limits and accounts |
| `↑` `↓` · `Enter` | Select a profile and inspect its details |
| `w` | Toggle countdowns and local reset dates |
| `r` · `q` | Refresh or quit |

Email addresses appear in the accounts tab and details. Piping `codex acc list` produces a plain limits table.

## Configuration

Create `~/.config/codex-relay/config.json` if you want shortcuts. Replace the example paths with your own.

```json
{
  "projects": {
    "web": "~/Projects/website",
    "api": "~/Projects/service"
  }
}
```

Now `codex web` opens the website from any folder. `codex 2 api resume` shows API conversations for profile 2. Pick names that differ from your commands and profiles.

All switches in the [example configuration](examples/config.example.json) start off.

| Setting | What it enables |
| --- | --- |
| `share_history` | Continue a conversation in a new chat on another profile |
| `share_config` | Link `~/.codex/config.toml` for profiles that have no config of their own |
| `auto_no_sleep` | Manage sleep protection while Relay is running |
| `sandbox`, `approval` | Optional defaults for `--sandbox` and `--ask-for-approval` |

Explicit CLI options take priority. A fresh installation leaves permission settings to Codex.

<details>
<summary><strong>What does a continuation share?</strong></summary>

A normal resume opens the original conversation on its own profile with the same ID. With `share_history` enabled, Relay can start a **new chat** on a different available profile if the original profile is busy or unavailable. During a running chat, a switch requires an explicit usage-limit event from Codex. Relay never replays `exec` or `review`.

Relay writes a private Markdown snapshot and gives the new client local paths to that note and the original log. The note can include messages, replies, progress updates, image references and recovered attachments. Long histories prioritize recent messages. The continuation prompt and section headings are in Russian. Running processes and tool state stay in the original session.

**Enable this only for profiles allowed to share the project and its history.** The receiving client can read that material and send it to the model.

</details>

<details>
<summary><strong>Sleep protection and manual window placement</strong></summary>

`codex nosleep` enables manual protection, including closed-lid operation. `codex nosleep status` shows the current state. `codex nosleep off` restores normal sleep. A manual setting stays on until you turn it off. When Relay enabled sleep protection automatically, the last active window tries to restore normal sleep.

The system-wide `pmset` change may prompt for your macOS password. The display helper uses the built-in panel's brightness controls when macOS makes them available through the private DisplayServices framework.

Arrange windows yourself. Relay leaves their positions and Spaces alone. Upgrading from the previous version removes its window helper link and ignores the old `auto_tile` setting.

</details>

<details>
<summary><strong>Match the Kitty preview</strong></summary>

Install [CodexHUDv4.ttf](assets/CodexHUDv4.ttf) in `~/Library/Fonts`, add the [symbol map](examples/kitty.conf) to `~/.config/kitty/kitty.conf` and restart Kitty. Try `codex --demo`. Without the font Relay uses Unicode symbols.

`CODEX_HUD_FONT=0` forces the Unicode fallback. `NO_COLOR=1` disables colors. With `--no-alt-screen` Relay updates a single line in place. The moon appears when sleep protection is active.

</details>

<details>
<summary><strong>Where does my data live?</strong></summary>

Profile `1` uses `~/.codex`. Additional profiles live in `~/.codex-accounts`. Profile `2` uses subfolder `1`, and `work` uses `work`. Relay keeps reservations in `.relay-locks`, local usage hints in `.relay-cache`, continuation notes in `.relay-history` and archived profiles in `.archive`. Keep these directories private.

Codex handles sign-in and usage checks. Relay stores no email addresses in the usage cache. Turning off `share_config` stops new links from being created. Existing links stay in place.

</details>

## Update or uninstall

Run these commands from the checkout to update and verify the installed files.

```sh
git pull --ff-only
./install.sh
./install.sh check
```

New launches use the update immediately. If an older window still prints `Waiting #1`, let that session finish. You can try `codex --demo` in another tab without interrupting it.

To uninstall, turn off any manual protection with `codex nosleep off`, remove the `source` line from `~/.zshrc`, then run `./install.sh uninstall`. Open a fresh tab. Profiles and conversations remain on disk.

## Development

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

The tests use temporary homes, a fake client, pseudo-terminals and simulated power settings. They require no sign-in.

Independent project tested with Codex CLI `0.178.0` on macOS. Relay depends on the local conversation format and `codex app-server` responses.
