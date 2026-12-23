"""The ARM build of LBreakoutHD runs from an ordinary disk folder, under qemu.

Build it first: uv run mogrix y2 build lbreakouthd --target arm
"""

from __future__ import annotations

import shutil

from mogrix.y2.hostsim import HostSim
from mogrix.y2.recipe import WORK, prefix_dir
from tests.y2.lbhelpers import save_picture, start_level, wait_menu

QEMU = WORK / "bin" / "qemu-arm-static"
ROOTFS = WORK / "rootfs"


def test_arm_game_plays_from_a_disk_folder():
    # Under qemu on a 64-bit computer ext4 gives folder positions that do not
    # fit the 32-bit readdir. Tests may use a tmpfs, so do not use tmp_path.
    prefix = prefix_dir("arm")
    program = prefix / "bin" / "lbreakouthd"
    assert program.is_file(), f"build the ARM game first: {program} is missing"
    folder = WORK / "tmp" / "arm-game-test"
    shutil.rmtree(folder, ignore_errors=True)
    try:
        for name in ("bin", "lib", "share/lbreakouthd"):
            shutil.copytree(prefix / name, folder / "app" / name, symlinks=True)
        argv = [str(QEMU), "-L", str(ROOTFS), str(folder / "app/bin/lbreakouthd")]
        env = {"MOGRIX_APP_DIR": str(folder / "app")}
        with HostSim(argv, folder / "home", env=env) as sim:
            wait_menu(sim)
            start_level(sim)
            save_picture(sim, "L9", "arm-level")
            assert sim.close() == 0
    finally:
        shutil.rmtree(folder, ignore_errors=True)
