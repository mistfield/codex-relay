# Codex Relay

[Русский](README.md) · [Install](#install) · [Commands](#commands) · [Configuration](#configuration)

**Run multiple Codex CLI profiles from one macOS terminal.** Jump into a project, find a conversation by title and pick up where you left off. Relay checks which profile is free before it launches the client.

![A Kitty window showing active sleep protection. The second line changes in place from checking accounts to switching from profile 2 to profile 3.](docs/status.svg)

The window title shows the profile and project. Between clients, Relay displays up to two lines of status. They disappear on launch, leaving your scrollback intact. Errors and confirmation prompts stay visible.

## Install

You need macOS, zsh, Git, Python 3.11+ available as `python3` and an installed [Codex CLI](https://github.com/openai/codex). Relay uses the Python standard library. Kitty and Swift are optional.

```sh
git clone https://github.com/mistfield/codex-relay.git
cd codex-relay
python3 install.py
source "$HOME/.local/bin/codex-relay.zsh"
codex acc list
```

The installer creates symlinks in `~/.local/bin`. Keep the checkout in place. Add the following line to `~/.zshrc` to enable Relay in new tabs.

```sh
source "$HOME/.local/bin/codex-relay.zsh"
```

Use `command codex login` for your first sign-in. You can always reach the original CLI through `command codex`.

> **Try it offline.** Run `python3 demo.py` from the checkout for a four-second preview. It simulates both states without signing in, reading accounts or changing power settings.

## Commands

| Task | Command |
| --- | --- |
| Start in the current folder | `codex` |
| Browse this project's conversations | `codex resume` |
| Open the latest conversation here | `codex resume --last` |
| Search across projects | `codex resume --all` |
| Check remaining usage and active windows | `codex acc list` |
| Add a profile through the Codex sign-in flow | `codex acc add work` |
| Start on a specific profile | `codex work` or `codex 2` |
| Sign in to an existing profile again | `codex acc login work` |
| Archive an idle profile and its history | `codex acc rm work` |
| Show help | `codex acc help` |

### Find a conversation

Run `codex resume`, press `/` and type part of a title, ID or profile name. Press `Enter` to finish the search, select a row with the arrow keys and press `Enter` again. `OPEN` marks conversations in another window. A `↳` marks a continuation.

The picker reads local history. Relay checks availability after you choose a conversation. If all eligible profiles are busy or at their limits, press `y` to queue or `Enter` to exit. Cancel a queued launch with `Ctrl+C`.

### Read the limits view

![Four fictional profiles. The first is busy, the second is waiting for a reset and the third and fourth are ready.](docs/accounts.svg)

Profile `1` is working on `web`. Profile `2` has 18 minutes left before its five-hour window resets. `Next → 3` shows the current candidate for a fresh launch. Relay will verify availability again before starting the client.

`Tab` switches between limits and accounts, `Enter` opens details, `w` toggles reset dates, `r` refreshes and `q` quits. Email addresses appear in the accounts tab and detail view.

## Configuration

The file `~/.config/codex-relay/config.json` is optional. Set `projects` to your own folders or start with the [example configuration](examples/config.example.json).

```json
{
  "projects": {
    "web": "~/Projects/website",
    "api": "~/Projects/service"
  }
}
```

Now `codex web` opens the website from any folder. `codex 2 api resume` shows API conversations for profile 2. Choose shortcuts that differ from existing account names and commands.

| Setting | Purpose | Default |
| --- | --- | --- |
| `share_history` | Continue in a new chat on another profile | `false` |
| `share_config` | Link `~/.codex/config.toml` for profiles without their own file | `false` |
| `auto_no_sleep` | Manage sleep protection during a session | `false` |
| `auto_tile` | Arrange terminal windows across macOS Spaces | `false` |
| `sandbox`, `approval` | Set defaults for `--sandbox` and `--ask-for-approval` | Codex settings |

Explicit CLI flags take priority. A fresh installation leaves permissions and approval policy under Codex control.

<details>
<summary><strong>What moves to a new chat?</strong></summary>

Ordinary `resume` opens the original conversation with the same ID on its own profile. When you enable `share_history`, Relay can open a **new chat** on another available profile if the original profile is busy or out of usage. During a chat, a handoff requires an explicit usage-limit event from Codex.

Relay writes a local Markdown snapshot and passes paths to that file and the original log to the next client. The snapshot may contain messages, replies, progress reports and references to images. Large conversations prioritize recent messages. Some attachments are recovered as local copies. Running processes and tool state stay with the original session. The generated handoff prompt and section headings are currently in Russian.

Enable this only for profiles that can share the project's contents. The receiving client can read that history and send it to the model. Relay does not replay `exec` or `review` on another profile.

</details>

<details>
<summary><strong>Sleep, windows and Kitty icons</strong></summary>

`codex nosleep` enables manual sleep protection, including closed-lid operation. `codex nosleep status` reports the current state and `codex nosleep off` restores normal sleep. Changing the system-wide `pmset` setting may require your macOS password. If Relay enabled protection automatically, it tries to restore normal sleep after the last active window closes. Manual mode stays on until you turn it off.

`auto_tile` requires Swift from Xcode Command Line Tools and macOS Accessibility permission. It uses window management and Spaces features including private APIs. Behavior may change with macOS updates.

For the icons in the preview, install [CodexHUDv4.ttf](assets/CodexHUDv4.ttf) in `~/Library/Fonts` and add the [symbol map](examples/kitty.conf) to `~/.config/kitty/kitty.conf`. Relay uses regular Unicode symbols without the font. Set `CODEX_HUD_FONT=0` to force that fallback. `NO_COLOR=1` disables status colors. With `--no-alt-screen` the status updates on a single line.

</details>

<details>
<summary><strong>Local data</strong></summary>

Profile `1` uses `~/.codex`. Additional profiles live inside `~/.codex-accounts`. Profile `2` uses subfolder `1`, and `work` uses `work`. Relay also keeps `.relay-locks`, `.relay-cache`, `.relay-history` and `.archive` there. The installed Codex CLI handles sign-in and limit checks. Keep these directories private.

With `share_config` enabled, changes to the shared `config.toml` apply to linked profiles. Turning off this setting stops new links from being created. Existing links remain in place.

</details>

## Update or uninstall

Run `git pull --ff-only` and `python3 install.py check` from the checkout. The next launch will use the updated files.

To uninstall, turn off any manual sleep protection with `codex nosleep off`, remove the `source` line from `~/.zshrc` and run `python3 install.py uninstall`. Open a new tab to use the original `codex` command. Profiles and conversation history remain on disk.

## Tests

```sh
python3 -m unittest discover -s tests -v
```

The tests run in temporary home directories with synthetic profiles and a fake client. They exercise handoffs, queueing, terminal restoration and error handling without signing in.

Independent project for Codex CLI. Relay relies on the local session format and `codex app-server` responses. Tested with CLI `0.178.0` on macOS.
