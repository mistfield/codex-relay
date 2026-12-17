#!/usr/bin/env python3
"""Play a short, offline preview. No client, account reads or power changes."""

import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent / "bin"))

from codex_status import LaunchStatus, status_lines  # noqa: E402


def main() -> int:
    hud = LaunchStatus()
    if not hud.enabled:
        print(*status_lines("checking accounts", awake=True, width=80, height=2, color=False), sep="\n")
        return 0
    hud.awake = True  # Simulated status only.
    try:
        for _ in range(20):
            hud.checking()
            time.sleep(0.125)
        hud.switching("2", "3")
        time.sleep(1.5)
    except KeyboardInterrupt:
        return 130
    finally:
        hud.close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
