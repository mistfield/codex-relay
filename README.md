# Codex Relay

[Quick start](#quick-start) · [Commands](#commands) · [Conversations](#find-a-conversation) · [Limits](#read-the-limits-view) · [Configuration](#configuration) · [Update](#update-or-uninstall)

**Codex Relay** launches [Codex CLI](https://github.com/openai/codex) on macOS. Run `codex` to pick an available profile, `codex acc ls` to check limits or `codex resume` to find a conversation across profiles.

<p>
<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/rio/status.png">
  <img src="docs/rio/status.gif" alt="An apricot hourglass turns as Relay checks profiles. An arrow shows the switch from 2 to 3, then the title changes to codex · 3 · web.">
</picture>
</p>

If a profile hits a usage limit, Relay can open a **new chat** on another profile with the saved conversation. The demo shows the profile check and the switch from **2** to **3**.

**History sharing is off by default.** Enable [`share_history`](#configuration) only for profiles allowed to access the same project and conversation.

## Quick start

You need macOS, zsh, Git, [Rust 1.90 or later](https://rust-lang.org/tools/install/) with Cargo, and the Codex CLI. Rust is only needed to build and update Relay.

```sh
git clone https://github.com/mistfield/codex-relay.git
cd codex-relay
./install.sh
source "$HOME/.local/bin/codex-relay.zsh"
codex --demo
```

All three demos run offline with sample profiles and leave your accounts and sleep settings untouched. Relay uses standard Unicode symbols by default. For the animated icons in the recordings, see [Rio and Kitty](#rio-and-kitty).

<details>
<summary><strong>Watch startup and the queue</strong></summary>

**`codex --demo start`** shows Relay checking profiles and selecting account 12. The moon turns green when sleep protection is confirmed.

<p>
<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/rio/start.png">
  <img src="docs/rio/start.gif" alt="The hourglass gives way to two stars as Relay selects account 12.">
</picture>
</p>

**`codex --demo queue`** shows the next reset in local time and the profile expected to become available. The hourglass slows to one turn every three seconds. The countdown beside it shows the time until the reset.

<p>
<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/rio/queue.png">
  <img src="docs/rio/queue.gif" alt="An hourglass turns over beside the countdown, then Relay switches from profile 2 to profile 3.">
</picture>
</p>

</details>

For your first sign-in, run `command codex login`. If you already use Codex, try `codex acc ls`. Add this line to `~/.zshrc` to enable Relay in new tabs.

```sh
source "$HOME/.local/bin/codex-relay.zsh"
```

The installer copies one binary and the shell function to `~/.local/lib/codex-relay`, then creates links in `~/.local/bin`. You can move the checkout afterwards. The original CLI remains available through `command codex`.

## Commands

| What you want to do | Command |
| --- | --- |
| Start in this folder with an available profile | `codex` |
| Give a new chat a name up front | `codex --title "Night Train"` |
| Browse conversations for this folder and its subfolders | `codex resume` |
| Continue the most recent one | `codex resume --last` |
| Search all projects | `codex resume --all` |
| Open the latest chat in a chain | `codex resume "Night Train"` |
| Open a particular part by ID or numbered title | `codex resume "Night Train #2"` |
| See limits and open windows | `codex acc ls` |
| Create a local profile and sign in through Chrome Incognito | `codex acc add work` |
| Choose a profile for launch | `codex work` or `codex 2` |
| Sign in to a profile again | `codex acc login work` |
| Check sign-in without restarting the server | `codex acc login work status` |
| Archive an idle profile and its local history | `codex acc rm work` |
| [Reserve a profile for this folder](#reserve-an-account-for-a-workspace) for `exec` | `codex acc bind` |
| List reservations as JSON | `codex acc bindings` |
| Release the idle profile reserved for this folder | `codex acc unbind` |
| Check sleep protection | `codex nosleep status` |
| Preview startup, a switch or the queue | `codex --demo start`, `codex --demo` or `codex --demo queue` |
| Show help or the Relay version | `codex acc help` or `codex --relay-version` |

### Add a profile

`codex acc add work` opens the Codex sign-in link in a new Chrome Incognito window. Finish signing in there or press `Ctrl+C` in the terminal to cancel. Chrome shares one session across [all open Incognito windows](https://support.google.com/chrome/answer/95464?hl=en). Close them all between accounts to start fresh.

If Chrome is unavailable, use `codex acc add work --device-auth`. Relay never falls back to a regular browser window. `codex acc login work` keeps the usual Codex sign-in flow for an existing profile.

To remove a profile from rotation, close its windows and run `codex acc rm work`. After confirmation, Relay stops the profile's background Codex server and moves its folder and local history to `.archive`. The account itself stays with its owner.

### Find a conversation

Run `codex resume` in the project folder. With a [project shortcut](#configuration) you can also run `codex web resume` from anywhere.

The picker and `codex resume --last` skip `exec` jobs by default, even with `--all`. Add `--include-non-interactive` to include those jobs. You can still open a specific job by ID or unique title.

<p>
<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/resume.svg">
  <img src="docs/resume.gif" alt="Searching for night narrows the list to three Night Train chats. The second is on profile 4. The chain runs from 2 to 4 to 3.">
</picture>
</p>

1. Press `/`, type part of a title, ID or profile name and press `Enter` to apply the filter.
2. Use `↑` and `↓` to inspect each part. A `↳` marks a continuation. `OPEN` means the chat is already open in another window.
3. Press `Enter` to resume. If you know the name, use `codex resume "Night Train"` for the latest part or `codex resume "Night Train #2"` for the chat on profile 4.

Each chain starts at `#1`. Reopening the same chat keeps its number. The detail area shows the sequence of accounts. A missing account appears as `…` when its place is known. An account filter still shows the original part numbers.

Press `n` on any part, type a name without the number and press `Enter`. The name applies to the whole chain in Relay. Press `Esc` to cancel. To remove a local name, press `n`, then `Enter` with an empty field. Original Codex titles remain searchable. A name shared by separate chains requires a choice in the menu.

The picker reads local history. Relay checks availability only after you choose a conversation. If every eligible profile is busy or at its limit, press `y` to wait or `Enter` to leave. `Ctrl+C` cancels a queued launch.

### Name new chats

Use `codex --title "Night Train"` to pick a name. After your first message, Relay saves it locally and asks Codex to set `Night Train #1`. A failed native rename leaves the local name available in Relay.

<details>
<summary><strong>Name new chats in English automatically</strong></summary>

For automatic naming, set `"english_titles": true` in [Configuration](#configuration). Codex gets one hint to name a new interactive chat in English without changing the language of replies. This depends on the model and its title tool. Relay carries a known name to the next profile and increments the number. If the topic is still unknown, the continuation prompt asks Codex to name the chat from its history.

Relay skips the hint if you pass `--profile` or already have `developer_instructions`. When it adds the hint, Relay also passes `--no-daemon`. This selects the embedded mode required for per-chat instructions and avoids a startup warning in Codex CLI 0.179.0.

</details>

### What happens during a switch

With `share_history` enabled, Relay can switch profiles after a usage limit. The new chat gets messages Codex recorded before the switch, including follow-ups rejected by the limit. Unsent drafts stay out of the transcript.

Once the wait ends, Relay checks profiles and prepares the transcript. In Rio and Kitty the arrow stays visible for at least 0.8 seconds with the default settings. The window title changes from `codex · 2 · web` to `codex · 3 · web` when the new client starts.

**The countdown shows the maximum wait before Relay looks for another profile.** A running command can be interrupted. Check its result before repeating it.

<details>
<summary><strong>How long does Relay wait for a command?</strong></summary>

With no outstanding work, Relay gives Codex one second to finish writing events. Otherwise the window title explains the wait.

- `limit · 5:00 max · waiting for commands` — Relay sees a command in progress. It also checks for a local shell job on macOS when a script has yet to report its result.
- `limit · 0:30 max · awaiting confirmation` — only unconfirmed script or polling results remain. Relay keeps the warning in the transcript if confirmation never arrives.

Both timers start at the **first limit**. They run in parallel and stop early when work finishes or the client exits. A new message pauses the switch while Codex handles it. Another rejection uses the time left. If work resumes or you change chats, the old countdown no longer applies.

At the deadline Relay closes the old client. It records known outcomes and unconfirmed work in `conversation.md` without including command text or output. For a long build, `CODEX_RELAY_MAX_DRAIN_SEC=1800 codex` allows up to 30 minutes. This overall limit also caps the confirmation wait (`CODEX_RELAY_CONFIRM_SEC`) and the initial pause (`CODEX_RELAY_DRAIN_SEC`).

</details>

<details>
<summary><strong>Which profile gets the conversation?</strong></summary>

1. Among profiles with at least 25% of the five-hour quota and 5% of the weekly quota left, Relay chooses the earliest five-hour reset.
2. If none qualify, Relay favors the largest remaining five-hour balance in the 6–24% range. Profiles with less than 5% of the weekly quota left are a fallback.
3. Relay uses profiles with 5% or less of the five-hour quota left only as a last resort for short conversations. For a transcript of 15 parts or more, Relay waits for a reset or another profile to become available. Wide panes show `need >5% (5h)` while waiting.

The same rules apply when `resume` automatically transfers a conversation because its owner is unavailable. Fresh launches, native resumes and explicitly selected profiles such as `codex 2 resume <ID>` keep their usual behavior. The part count measures the transcript the new chat will read and excludes command output.

</details>

<details>
<summary><strong>What do the startup animation and queue show?</strong></summary>

On a normal launch in Rio or Kitty, Relay starts checking profiles during the 0.76-second intro. It shows the result for 0.8 seconds once the intro and checks finish, even if the hourglass is still turning.

If you join the queue, each waiting window shows the next reset for its own place in line. Relay checks again before launching because another profile may become available sooner. Without a known reset time, the line reads `in queue · waiting for a free account`. Narrow panes show a shorter message.

</details>

<details>
<summary><strong>What does a continuation share?</strong></summary>

A normal resume opens the original conversation on its own profile with the same ID. With `share_history` enabled, Relay can start a **new chat** on a different available profile if the original profile is busy or unavailable. During a running chat, a switch requires an explicit usage-limit event from Codex. Relay never replays `exec` or `review`.

Relay collects user messages, replies and progress updates from linked sessions in the same working directory. It merges duplicate records of each message and saves available images alongside the transcript. If a previous log is unavailable, Relay checks the linked local snapshot for a matching session ID and working directory. The note flags gaps in the history.

Relay saves each log's ID, byte offset and checksum in `sources-v1.json`. A continuation inherits the conversation as it stood at handoff. Later messages stay in the original thread. Until the next turn begins, Relay can still pick up results for commands already in progress. If the index is missing or the recorded prefix has changed, Relay links to the matching saved transcript. Native Codex forks use the recorded fork point.

On subsequent transfers, Relay uses the image embedded in the message or the saved copy. If both are missing, Relay marks the attachment unavailable. It never substitutes a new file at the old clipboard path.

`codex resume "Fix the build" -i before.png after.png` attaches both files. To add a request, separate the paths from the prompt with `--`, as in `codex resume "Fix the build" -i before.png after.png -- "Compare these screenshots"`.

`conversation.md` holds up to 180,000 bytes. For long conversations, Relay also saves the entire recovered transcript in order in `part-0001.md`, `part-0002.md` and so on, each up to 12,000 bytes. When the transcript exceeds the main file's limit, the overview prioritizes the original request and the latest corrections.

The Russian continuation prompt asks the new chat to read every part, follow the latest instructions and verify the current state of the work. Running processes and tool state do not transfer. The prompt includes a path to the original log for checking missing details.

**Enable this only for profiles allowed to share the project and its history.** The receiving client can read that material and send it to the model.

</details>

### Read the limits view

Run `codex acc ls`. Here profile 1 is working on `web` and profile 2 has 18 minutes until its five-hour limit resets. `Next → 3` marks the current candidate for a new chat. Relay checks availability again at launch.

<p>
<picture>
  <source media="(prefers-reduced-motion: reduce)" srcset="docs/accounts.svg">
  <img src="docs/accounts.gif" alt="Four sample profiles. Profile 1 is busy, 2 is at its limit, and 3 and 4 are ready. The demo shows reset dates, profile details and both tabs.">
</picture>
</p>

| Key | Action |
| --- | --- |
| `Tab` | Switch between limits and accounts |
| `↑` `↓` · `Enter` | Select a profile and inspect its details |
| `w` | Toggle countdowns and local reset dates |
| `r` · `q` | Refresh or quit |

Email addresses appear in the accounts tab and details. Piping `codex acc ls` produces a plain limits table.

### Model and reasoning effort

Relay restores the model and reasoning effort from the last recorded turn when you resume a chat or switch profiles. After using `/model`, send a message so Codex records your choice. Each chat keeps its own settings. The shared `config.toml` stays unchanged.

<details>
<summary><strong>Override the model or effort for one chat</strong></summary>

Explicit `-m` and `-c model_reasoning_effort=low` options take precedence for their respective fields when opening a chat. A later in-chat selection applies to subsequent transfers. Codex chooses the initial settings for an explicit config profile or `--ignore-user-config`. Explicit providers and `--oss` keep their original flags.

To set effort for one chat’s next resume, create `~/.config/codex-relay/next/<thread-id>.json` containing `{"turn_id":"<last-turn-id>","effort":"low"}`. The file stops applying after the next recorded turn. An open window finishes its current response with the existing settings.

</details>

### Reserve an account for a workspace

A non-interactive client can reserve a profile across `exec` turns. Give each conversation its own folder. A reservation survives client exits and keeps that profile out of normal rotation.

In zsh, use `codex acc bind` to reserve a profile and `codex acc bindings` to list reservations. Before deleting a folder, run `codex acc unbind` inside it. This releases the idle profile and preserves the conversation and files.

<details>
<summary><strong>Start a conversation and resume it from a client</strong></summary>

In a script, call `codex-relay` directly from the conversation’s folder. Make sure `~/.local/bin` is on your `PATH`. **Check the JSON status after every bind.** The command can exit successfully even when the profile is busy.

1. Run `codex-relay acc bind`. Read the JSON response. Continue only when `status` is `ready` and save `account`.
2. Run `codex-relay --bound "$account" -- exec --json -` and supply the prompt on stdin. Check for `relay.ready`, then save the thread ID from `thread.started`.
3. Before the next turn, run `codex-relay acc bind "$account"`. If the same account is ready, use `codex-relay --bound "$account" -- exec --json resume "$id" -`.
4. If the profile changes, verify that `previous` matches the expected account. Start a new session with only that conversation’s visible history. The client keeps the transcript and checks unfinished work.

</details>

<details>
<summary><strong>Handle limits and missing reservations</strong></summary>

A busy or unverified profile keeps its reservation. Wait if no profile is available. Automatic transfer requires both a confirmed usage limit and `share_history`. On `relay.usage_limit`, check the binding again. Investigate other errors before resubmitting a request.

Record explicit releases in the client journal. On the next request after a release, use `codex-relay acc bind --released "$account"`. With `share_history` disabled, only the original account is eligible. If a reservation disappears unexpectedly, `acc bind "$account"` reports `unbound`. Check what happened before continuing.

Reservations live in `~/.codex-accounts/.relay-locks/.workspace-bindings.json`.

</details>

## Configuration

To set project shortcuts and enable English chat titles, create `~/.config/codex-relay/config.json`. Replace the example paths with your own.

```json
{
  "english_titles": true,
  "projects": {
    "web": "~/Projects/website",
    "api": "~/Projects/service"
  }
}
```

Now `codex web` opens the website from any folder. `codex 2 api resume` shows API conversations for profile 2. Pick names that differ from your commands and profiles. To continue on another profile, enable `share_history` separately.

All switches in the [example configuration](examples/config.example.json) start off.

| Setting | What it enables |
| --- | --- |
| `share_history` | Continue a conversation in a new chat on another profile |
| `english_titles` | Ask for an English topic on a new chat and name continuations automatically |
| `exclude_default` | Keep account 1 (`~/.codex`) outside Relay. Other IDs stay the same. Specify a profile for admin commands, e.g. `codex 2 login status` |
| `share_config` | Link `~/.codex/config.toml` for profiles that have no config of their own |
| `auto_no_sleep` | Manage sleep protection while Relay is running |
| `sandbox`, `approval` | Optional defaults for `--sandbox` and `--ask-for-approval` |

Explicit CLI options take priority. A fresh installation leaves permission settings to Codex. Relay accepts `on-request` or `never` for `approval`. Omit it to use the CLI default.

### Workspace Write and Approve for me

For one chat, run `codex --approve-for-me` from the project folder. Workspace Write limits where Codex can edit files. [Approve for me](https://developers.openai.com/codex/agent-approvals-security/#automatic-approval-reviews) sends eligible requests to a separate reviewer that can approve or deny them.

To use both by default, set these top-level keys in the active profile’s `config.toml`. If profiles share `~/.codex/config.toml`, edit that file once.

```toml
sandbox_mode = "workspace-write"
approval_policy = "on-request"
approvals_reviewer = "auto_review"
```

If Relay’s `config.json` already sets `sandbox` or `approval`, remove those overrides or set them to `workspace-write` and `on-request` respectively.

<details>
<summary><strong>Sleep protection and manual window placement</strong></summary>

`codex nosleep` enables manual protection, including closed-lid operation. `codex nosleep status` shows the current state. `codex nosleep off` restores normal sleep. A manual setting stays on until you turn it off.

When Relay enables sleep protection automatically, it tries to restore normal sleep as the last protected tab closes. Each tab remembers its `auto_no_sleep` setting at launch. Tabs opened after you disable it do not extend protection.

The system-wide `pmset` change may prompt for your macOS password. The display helper uses the built-in panel's brightness controls when macOS makes them available through the private DisplayServices framework.

Relay leaves window positions and Spaces alone. The installer removes the legacy window helper link. Relay ignores the old `auto_tile` setting.

</details>

### Rio and Kitty

The green moon beside `no-sleep active` confirms sleep protection. In Rio, an apricot hourglass marks a profile check or a wait in the queue. Two stars appear when Relay selects a profile or switches to another one. You can keep your terminal palette and Codex theme.

<details>
<summary><strong>Set up the animated icons in Rio</strong></summary>

**Rio** uses one optional font, [CodexHUDMotion.ttf](assets/CodexHUDMotion.ttf). Run these commands from the checkout to install or replace it.

```sh
mkdir -p "$HOME/Library/Fonts"
install -m 644 assets/CodexHUDMotion.ttf "$HOME/Library/Fonts/"
```

Edit `~/.config/rio/config.toml` using the [Rio example](examples/rio.toml).

- **First setup** — add `CODEX_HUD_FONT=motion` to the top-level `env-vars` list and the three ranges to `symbol-map` under `[fonts]`. Keep your other entries.
- **Upgrading from the round clock** — change the font for the existing `E910`–`EA30` range from `CodexHUDv4` to `CodexHUDMotion`. All three ranges now use the same font.

Restart Rio and run `codex --demo queue`. The font includes 16 frames of falling sand and 32 for the turn.

</details>

**Kitty** keeps the classic moon and clock. Install [CodexHUDv4.ttf](assets/CodexHUDv4.ttf), add the [symbol map](examples/kitty.conf) to `~/.config/kitty/kitty.conf` and restart Kitty.

`no-sleep mode …` means Relay is waiting for macOS. If the request fails, Relay shows `no-sleep off`. Check the current setting with `codex nosleep status`.

<details>
<summary><strong>Missing colors or icons?</strong></summary>

If the terminal inherited `NO_COLOR=1`, try the demo and a chat with colors enabled for those commands only.

```sh
(unset NO_COLOR && codex --demo)
(unset NO_COLOR && codex)
```

If symbols appear as empty boxes, try `CODEX_HUD_FONT=0 codex --demo` for standard Unicode. With `--no-alt-screen`, Relay updates one line in place. Inside tmux and GNU Screen it skips the startup animation and the temporary preview title.

</details>

<details>
<summary><strong>Where does my data live?</strong></summary>

Profile `1` uses `~/.codex`. Additional profiles live in `~/.codex-accounts`. Profile `2` uses subfolder `1`, and `work` uses `work`. Relay keeps reservations in `.relay-locks`, local usage hints in `.relay-cache`, continuation notes in `.relay-history`, names and part numbers in `.relay-titles` and archived profiles in `.archive`. Keep these directories private.

Codex handles sign-in and usage checks. Relay stores no email addresses in the usage cache. Turning off `share_config` stops new links from being created. Existing links stay in place.

</details>

## Update or uninstall

Run these commands from the checkout to update and verify the installed files.

```sh
git pull --ff-only
./install.sh
./install.sh check
```

New launches use the update immediately. Running sessions keep the previous version. Check with `codex --relay-version` in another tab.

The installer keeps your terminal settings and fonts. To switch from the clock to the hourglass in Rio, [update the font and symbol map](#rio-and-kitty), then run `codex --demo queue`.

To uninstall, turn off any manual protection with `codex nosleep off`, remove the `source` line from `~/.zshrc`, then run `./install.sh uninstall`. Open a fresh tab. Profiles and conversations remain on disk.

## Development

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

The tests use temporary homes, a fake client, pseudo-terminals and simulated power settings. They require no sign-in.

Relay ships with the [Rio motion font](assets/CodexHUDMotion.ttf). To rebuild it from the classic font and the [Rust drawing code](examples/build_motion/shapes.rs), run `cargo run --locked --example build_motion`. This updates only the file in `assets/`. The font builder uses a development dependency, so a normal Relay build skips it.

Run `cargo test --locked --example build_motion` to check that the generated font matches the committed file byte for byte and that older symbol maps still work.

Independent project tested with Codex CLI `0.179.0` and Rio `0.5.32` on macOS. Relay depends on the local conversation format and `codex app-server` responses.
