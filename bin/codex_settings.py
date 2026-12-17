"""Local settings. Only read the user's config, never a file from a project checkout."""

from __future__ import annotations

import json
import re
from dataclasses import dataclass, field
from functools import lru_cache
from pathlib import Path

ADMIN_SUBCMDS = {
    "login",
    "logout",
    "mcp",
    "plugin",
    "app-server",
    "remote-control",
    "app",
    "completion",
    "update",
    "doctor",
    "sandbox",
    "debug",
    "queue",
    "archive",
    "delete",
    "migrate-rollouts",
    "migrate-nfs-db",
    "unarchive",
    "exec-server",
    "features",
    "help",
}
AGENT_SUBCMDS = {"exec", "e", "resume", "fork", "review", "agents"}
RESERVED = ADMIN_SUBCMDS | AGENT_SUBCMDS | {"free", "acc", "default", "nosleep"}
NAME = re.compile(r"[a-zA-Z0-9][a-zA-Z0-9._-]{0,99}")


@dataclass(frozen=True)
class Settings:
    projects: dict[str, Path] = field(default_factory=dict)
    auto_no_sleep: bool = False
    auto_tile: bool = False
    share_history: bool = False
    share_config: bool = False
    sandbox: str = ""
    approval: str = ""


def settings() -> Settings:
    return _load(Path.home() / ".config/codex-relay/config.json")


@lru_cache(maxsize=1)
def _load(path: Path) -> Settings:
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except FileNotFoundError:
        return Settings()
    except (ValueError, RecursionError) as exc:
        raise ValueError(f"Invalid JSON in {path}.") from exc
    if not isinstance(data, dict) or data.keys() - Settings.__dataclass_fields__.keys():
        raise ValueError(f"Unexpected settings in {path}. Check the example config.")
    for key in ("auto_no_sleep", "auto_tile", "share_history", "share_config"):
        if type(data.get(key, False)) is not bool:
            raise ValueError(f"Expected true or false for {key} in {path}.")
    for key, allowed in (
        ("sandbox", ("read-only", "workspace-write", "danger-full-access")),
        ("approval", ("untrusted", "on-failure", "on-request", "never")),
    ):
        if key in data and data[key] not in allowed:
            raise ValueError(f"Invalid {key} setting in {path}.")
    projects = data.pop("projects", {})
    if not isinstance(projects, dict):
        raise ValueError(f"Expected a projects object in {path}.")
    result = {}
    for name, value in projects.items():
        if not NAME.fullmatch(name) or name.isdigit() or name in RESERVED:
            raise ValueError(f"Invalid or reserved project name in {path}.")
        if not isinstance(value, str) or not value.isprintable() or not value.startswith(("~/", "/")):
            raise ValueError(f"Expected an absolute path or ~/… for {name} in {path}.")
        result[name] = Path(value).expanduser().resolve()
    return Settings(projects=result, **data)
