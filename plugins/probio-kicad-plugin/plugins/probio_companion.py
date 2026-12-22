"""Probio Ultra-Thin KiCad Companion Plugin (< 200 LOC, ADR-0004).

Zero simulation, parsing, or heavy UI logic lives here.
Responsibilities:
  1. 1-click "Simulate in Probio" toolbar action opening/focusing Probio on the active `.kicad_pro`.
  2. Authenticated local IPC bridge (`0600` Unix socket + `0600` session token file, never CLI argv)
     for Pcbnew SOA/thermal stress footprint highlighting.
"""

from __future__ import annotations

import json
import os
import platform
import shutil
import socket
import subprocess
from pathlib import Path
from typing import Any

try:
    import pcbnew  # type: ignore[import-not-found]
except ImportError:  # Allows headless unit testing outside KiCad
    pcbnew = None


def discover_probio_app() -> list[str]:
    """Locate the native Probio desktop launcher on macOS, Linux, or Windows."""
    sys_name = platform.system()
    if sys_name == "Darwin":
        app = Path("/Applications/Probio.app")
        if app.exists():
            return ["open", "-a", str(app), "--args"]
    for cand in ("probio-desktop", "probio"):
        found = shutil.which(cand)
        if found:
            return [found]
    return ["probio-desktop"]


def read_ipc_session(project_dir: Path) -> tuple[Path, str] | None:
    """Read per-project authenticated local IPC endpoint and 0600 session token."""
    ipc_dir = project_dir / ".probio" / "ipc"
    sock_path = ipc_dir / "bridge.sock"
    token_path = ipc_dir / "session.token"
    if not sock_path.exists() or not token_path.exists():
        return None
    token = token_path.read_text(encoding="utf-8").strip()
    if not token:
        return None
    return sock_path, token


def query_pcb_soa_highlights(project_dir: Path) -> dict[str, Any] | None:
    """Pull per-component SOA/thermal stress percentages from a running Probio instance."""
    sess = read_ipc_session(project_dir)
    if sess is None or not hasattr(socket, "AF_UNIX"):
        return None
    sock_path, token = sess
    payload = json.dumps({"token": token, "action": "get_soa_highlights"}) + "\n"
    try:
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as s:
            s.settimeout(1.5)
            s.connect(str(sock_path))
            s.sendall(payload.encode("utf-8"))
            data = s.recv(65536).decode("utf-8").strip()
            return json.loads(data) if data else None
    except OSError:
        return None


def launch_probio_for_project(project_path: Path) -> None:
    """Open or focus Probio on `project_path` without passing secrets on argv."""
    cmd = discover_probio_app() + [str(project_path)]
    subprocess.Popen(cmd, start_new_session=True)


def apply_soa_highlights_to_board(board: Any, highlights: dict[str, Any]) -> int:
    """Highlight stressed footprints directly inside KiCad Pcbnew."""
    if board is None or not highlights:
        return 0
    stresses: dict[str, float] = highlights.get("stress_pct_by_ref", {})
    marked = 0
    for fp in board.GetFootprints():
        ref = fp.GetReference()
        pct = float(stresses.get(ref, 0.0))
        if pct >= 80.0:
            fp.SetSelected()
            marked += 1
        else:
            fp.ClearSelected()
    if pcbnew is not None:
        pcbnew.Refresh()
    return marked


if pcbnew is not None:

    class ProbioCompanionAction(pcbnew.ActionPlugin):  # type: ignore[misc]
        def defaults(self) -> None:
            self.name = "Simulate in Probio"
            self.category = "Simulation"
            self.description = "Open active project in Probio and sync SOA/Thermal stress highlights"
            self.show_toolbar_button = True
            icon = Path(__file__).resolve().parent / "probio-kicad-toolbar-24.png"
            if icon.exists():
                self.icon_file_name = str(icon)

        def Run(self) -> None:
            board = pcbnew.GetBoard()
            board_file = Path(board.GetFileName()) if board and board.GetFileName() else None
            if board_file is None:
                return
            project_dir = board_file.parent
            pro_file = board_file.with_suffix(".kicad_pro")
            highlights = query_pcb_soa_highlights(project_dir)
            if highlights and not highlights.get("stale", False):
                apply_soa_highlights_to_board(board, highlights)
            else:
                launch_probio_for_project(pro_file if pro_file.exists() else board_file)

    ProbioCompanionAction().register()
