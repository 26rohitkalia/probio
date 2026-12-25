"""A button in KiCad's board editor that opens the board in Probio (ADR-0004).

That is all it does. Everything else goes through KiCad's own API, from Probio.
"""

import os
import platform
import shutil
import subprocess
from pathlib import Path

try:
    import pcbnew
except ImportError:  # outside KiCad, in a test
    pcbnew = None


def command(file):
    """What opens `file` in Probio, or None if Probio isn't found."""
    system = platform.system()
    if system == "Darwin":
        # Brings a running Probio to the front and hands it the file.
        return ["open", "-a", "Probio", str(file)]
    app = shutil.which("probio-desktop")
    if app is None and system == "Windows":
        roots = [os.environ.get(k) for k in ("LOCALAPPDATA", "PROGRAMFILES")]
        places = [Path(r) / "Probio" / "probio-desktop.exe" for r in roots if r]
        app = next((str(p) for p in places if p.is_file()), None)
    return [app, str(file)] if app else None


def open_in_probio(board_file):
    """Open the project of a board. Returns what went wrong, or None."""
    if not board_file:
        return "Save the board first, so that Probio can find its project."
    if not Path(board_file).with_suffix(".kicad_sch").is_file():
        return "There is no schematic next to this board. Probio needs one to simulate."
    run = command(board_file)
    missing = "Probio is not installed, or not where it is looked for."
    if run is None:
        return missing
    try:
        if run[0] == "open":
            done = subprocess.run(run, capture_output=True, timeout=20, check=False)
            return missing if done.returncode else None
        subprocess.Popen(run, start_new_session=True)
    except (OSError, subprocess.SubprocessError):
        return missing
    return None


if pcbnew is not None:

    class OpenInProbio(pcbnew.ActionPlugin):
        def defaults(self):
            self.name = "Open in Probio"
            self.category = "Simulation"
            self.description = "Simulate this board in Probio"
            self.show_toolbar_button = True
            self.icon_file_name = str(Path(__file__).with_name("probio-kicad-toolbar-24.png"))

        def Run(self):
            problem = open_in_probio(pcbnew.GetBoard().GetFileName())
            if problem:
                import wx

                wx.MessageBox(problem, "Probio", wx.OK | wx.ICON_INFORMATION)

    OpenInProbio().register()
