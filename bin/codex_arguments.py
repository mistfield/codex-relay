"""One parse of the local shortcuts plus the Codex arguments we may need to preserve."""

from __future__ import annotations

import os
from pathlib import Path

from codex_activity import short_project_name
from codex_profiles import resolve_profile_dir
from codex_sessions import UUID_RE
from codex_settings import (
    ADMIN_SUBCMDS,
    AGENT_SUBCMDS,
    NAME,
    RESERVED,
    settings,
)


def parse_relay_argv(argv):
    """Also accept the --cwd/--account prefix from a shell opened before the update."""
    opts = {
        "account": "",
        "cwd": os.getcwd(),
        "project_label": "",
        "accounts_dir": str(Path.home() / ".codex-accounts"),
        "explicit_project": False,
    }
    args = list(argv)
    if "--" in args and (
        args[0] == "--" or args[0] in ("--cwd", "--accounts-dir", "--project-label", "--account")
    ):
        pos = args.index("--")
        local, args = args[:pos], args[pos + 1 :]
        while local:
            key = local.pop(0).removeprefix("--").replace("-", "_")
            if key not in opts or not local:
                raise ValueError("Invalid local launch options.")
            opts[key] = local.pop(0)
            if key == "cwd":
                opts["explicit_project"] = True
    if args[:1] in (["acc"], ["nosleep"]):
        return opts, args
    root = Path(opts["accounts_dir"])
    projects = settings().projects
    while args:
        word = args[0]
        if word == "free":
            raise ValueError("Use codex [project]. A ready account is selected automatically.")
        if word in projects and not opts["explicit_project"]:
            opts.update(cwd=str(projects[word]), project_label=word, explicit_project=True)
        elif not opts["account"] and word == "default":
            opts["account"] = "1"
        elif not opts["account"] and word not in RESERVED and NAME.fullmatch(word):
            name, folder, _ = resolve_profile_dir(word, root)
            if not folder.is_dir() or folder.is_symlink():
                if word.isdigit():
                    raise ValueError(f"Account {word} not found. Run codex acc list.")
                break
            opts["account"] = name
        else:
            break
        args.pop(0)
    if opts["account"]:
        name, directory, _ = resolve_profile_dir(opts["account"], root)
        if not directory.is_dir() or directory.is_symlink():
            raise ValueError(f"Account {name} not found. Run codex acc list.")
        opts["account"] = name
    opts["project_label"] = opts["project_label"] or short_project_name(opts["cwd"])
    return opts, args


VALUES = {
    "-m",
    "--model",
    "-p",
    "--profile",
    "-s",
    "--sandbox",
    "-a",
    "--ask-for-approval",
    "-C",
    "--cd",
    "--add-dir",
    "--enable",
    "--disable",
    "--local-provider",
    "-c",
    "--config",
    "-i",
    "--image",
}
SWITCHES = {
    "--search",
    "--no-alt-screen",
    "--no-daemon",
    "--oss",
    "--strict-config",
    "--approve-for-me",
    "--dangerously-bypass-approvals-and-sandbox",
    "--dangerously-bypass-hook-trust",
    "--ignore-user-config",
    "--ignore-rules",
    "--trust",
}
OTHER_VALUES = {
    "--remote",
    "--remote-auth-token-env",
    "--env",
    "--output-schema",
    "--color",
    "-o",
    "--output-last-message",
    "--thread-source",
    "--cyber-access-program",
}
PICKER_FLAGS = {"--last", "--all", "--include-non-interactive"}


def parse_codex_args(args, base=None):
    """Keep the original order for native launches. Preserve flags on either side of resume."""
    base = Path(base or os.getcwd()).resolve()
    argv, flags, positional, unsupported, keys = [], [], [], [], set()
    picker_indices = []
    subcmd = None
    sub_index = None
    cwd = None
    bypass = False
    literal = False
    i = 0
    while i < len(args):
        arg = args[i]
        i += 1
        if arg == "--" and not literal:
            literal = True
            argv.append(arg)
            continue
        if not literal and arg.startswith("-") and arg != "-":
            key, eq, value = arg.partition("=")
            if not eq and key not in VALUES | OTHER_VALUES and len(arg) > 2 and arg[:2] in VALUES:
                key, value, eq = arg[:2], arg[2:], "="
            keys.add(key)
            if key in ("-h", "--help", "-V", "--version"):
                bypass = True
            if key in VALUES or key in OTHER_VALUES:
                if not eq:
                    if i == len(args):
                        raise ValueError(f"Missing value for {key}.")
                    value = args[i]
                    i += 1
                if key in ("-C", "--cd"):
                    if not value or cwd is not None:
                        raise ValueError("Specify the working folder once.")
                    cwd = str((base / Path(value).expanduser()).resolve())
                    # Popen(cwd=...) handles this for local commands, including relative paths.
                    # Keep an absolute value for the native client as well.
                    value = cwd
                if key in ("-c", "--config"):
                    keys.add("config:" + value.partition("=")[0].strip())
                pair = [key + "=" + value] if eq and key.startswith("--") else [key, value]
                argv.extend(pair)
                if key in VALUES:
                    flags.extend(pair)
                else:
                    unsupported.append(key)
            else:
                if key in PICKER_FLAGS:
                    if eq or key in {argv[j] for j in picker_indices}:
                        raise ValueError(f"Use {key} once, without a value.")
                    picker_indices.append(len(argv))
                argv.append(arg)
                if key in SWITCHES:
                    flags.append(arg)
                elif key not in PICKER_FLAGS:
                    unsupported.append(key)
            continue
        if not literal and subcmd is None and not positional and arg in ADMIN_SUBCMDS | AGENT_SUBCMDS:
            subcmd = arg
            sub_index = len(argv)
        else:
            positional.append((len(argv), arg))
        argv.append(arg)

    resume = subcmd == "resume"
    last = "--last" in keys
    identity = positional[0][1] if resume and positional and not last else None
    request = positional[0 if last else 1 :] if resume else []
    own_policy = bool(
        keys
        & {
            "--dangerously-bypass-approvals-and-sandbox",
            "--approve-for-me",
            "--profile",
            "-p",
            "--remote",
            "--cloud",
        }
    )
    return dict(
        argv=argv,
        subcmd=subcmd,
        subcmd_index=sub_index,
        keys=keys,
        picker_indices=picker_indices,
        is_passthrough=bypass or subcmd in ADMIN_SUBCMDS,
        explicit_cd=cwd,
        has_sandbox_flag=own_policy or bool(keys & {"-s", "--sandbox", "config:sandbox_mode"}),
        has_approval_flag=own_policy
        or bool(keys & {"-a", "--ask-for-approval", "config:approval_policy"}),
        resume_uuid=identity.lower() if identity and UUID_RE.fullmatch(identity) else None,
        identity=identity,
        identity_index=positional[0][0] if identity is not None else None,
        resume_request=request,
        preserved_tui_flags=flags,
        unsupported=unsupported,
        is_remote=bool(keys & {"--cloud", "--remote"}),
    )


def native_resume(parsed, sid):
    # The picker has already resolved flags such as --last and --all to a concrete ID.
    # Drop them by index so literal prompt text and option values are untouched.
    argv = []
    for i, arg in enumerate(parsed["argv"]):
        if i in parsed["picker_indices"]:
            continue
        argv.append(sid if i == parsed["identity_index"] else arg)
        if i == parsed["subcmd_index"] and parsed["identity_index"] is None:
            argv.append(sid)
    return argv


def apply_launch_defaults(codex_args, parsed):
    """Preserve existing local defaults without overriding explicit policies."""
    defaults = settings()
    prefix = []
    if defaults.approval and not parsed["has_approval_flag"]:
        prefix += ["-a", defaults.approval]
    if defaults.sandbox and not parsed["has_sandbox_flag"]:
        prefix += ["-s", defaults.sandbox]
    return prefix + list(codex_args)


def check_copy_mode(parsed):
    """Never turn review/exec/fork or a different workspace into an ordinary chat."""
    if parsed["subcmd"] not in (None, "resume") or parsed["unsupported"]:
        mode = ", ".join(parsed["unsupported"]) or parsed["subcmd"]
        raise ValueError(
            f"Cannot preserve {mode} in a new chat. The original conversation is unchanged."
        )
    if len(parsed["resume_request"]) > 1:
        raise ValueError("Quote the extra resume request as one message.")
    if any(k in parsed["keys"] for k in ("--remote", "--cloud", "--worktree")):
        raise ValueError("Open the original workspace to continue this conversation.")
