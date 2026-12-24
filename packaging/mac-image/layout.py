#!/usr/bin/env python3
"""How the opened disk image looks in Finder: its size, the places of the two icons, and the picture behind them.

layout.py write           writes the file DS_Store beside this script. Only after a change here, on any system, with two
                          libraries: pip install ds_store==1.3.4 mac_alias==2.2.4
layout.py check <folder>  compares an opened image with what stands here. Needs only Python.

`mac-app.sh image` just copies DS_Store. So the job that has the key for signing runs no library for this.
"""
import datetime
import pathlib
import plistlib
import struct
import sys

HERE = pathlib.Path(__file__).resolve().parent
NAME = next(line.strip()[1:-1] for line in (HERE / "../../crates/deskweave-core/src/name.rs").read_text().splitlines()
            if line.strip().startswith('"'))
PICTURE = ".background.tiff"
# In points, the middle of each icon. The ribbon of the picture meets the bands in the icon only at this place and size.
PLACES = {f"{NAME}.app": (165, 150), "Applications": (475, 150)}
WINDOW = {
    "WindowBounds": "{{200, 200}, {640, 368}}",  # 28 of it are the bar with the title, 32 on macOS 26
    "ContainerShowSidebar": False, "ShowSidebar": False, "ShowToolbar": False, "ShowStatusBar": False,
    "ShowPathbar": False, "ShowTabView": False, "PreviewPaneVisibility": False,
}
ICONS = {
    "viewOptionsVersion": 1, "arrangeBy": "none", "iconSize": 112.0, "textSize": 13.0, "labelOnBottom": True,
    "showIconPreview": True, "showItemInfo": False, "gridSpacing": 100.0, "gridOffsetX": 0.0, "gridOffsetY": 0.0,
    "scrollPositionX": 0.0, "scrollPositionY": 0.0,
    "backgroundType": 2, "backgroundColorRed": 1.0, "backgroundColorGreen": 1.0, "backgroundColorBlue": 1.0,
}


def write():
    from ds_store import DSStore
    from mac_alias import Alias, TargetInfo, VolumeInfo
    from mac_alias.alias import ALIAS_FIXED_DISK, ALIAS_KIND_FILE

    # The numbers and dates of a file differ in each image. With none that fit, Finder goes by the path.
    day = datetime.datetime(2026, 1, 1, tzinfo=datetime.timezone.utc)
    volume = VolumeInfo(NAME, day, b"H+", ALIAS_FIXED_DISK, 0, b"\0\0", posix_path=f"/Volumes/{NAME}")
    target = TargetInfo(ALIAS_KIND_FILE, PICTURE, 2, 0, day, b"\0" * 4, b"\0" * 4, folder_name=NAME, cnid_path=[],
                        carbon_path=f"{NAME}:{PICTURE}", posix_path=f"/{PICTURE}")
    file = HERE / "DS_Store"
    file.unlink(missing_ok=True)
    with DSStore.open(str(file), "w+") as store:
        store["."]["vSrn"] = ("long", 1)
        store["."]["icvl"] = ("type", b"icnv")
        store["."]["bwsp"] = WINDOW
        store["."]["icvp"] = ICONS | {"backgroundImageAlias": Alias(volume=volume, target=target).to_bytes()}
        for name, place in PLACES.items():
            store[name]["Iloc"] = place


def check(folder):
    data = (folder / ".DS_Store").read_bytes()

    def entry(name, kind):
        key = struct.pack(">I", len(name)) + name.encode("utf-16-be") + kind + b"blob"
        assert data.count(key) == 1, f"{name} has no {kind.decode()} in the layout"
        start = data.index(key) + len(key)
        size = struct.unpack_from(">I", data, start)[0]
        return data[start + 4:start + 4 + size]

    for name, place in PLACES.items():
        assert (folder / name).exists(), f"{name} is not in the image"
        assert struct.unpack_from(">II", entry(name, b"Iloc")) == place, f"{name} is in another place"
    assert plistlib.loads(entry(".", b"bwsp")) == WINDOW, "the image opens in another size"
    icons = plistlib.loads(entry(".", b"icvp"))
    assert f"/{PICTURE}".encode() in icons.pop("backgroundImageAlias"), "the layout names another picture"
    assert icons == ICONS, "the icons have another size"
    for name, size in {"background.png": (640, 400), "background@2x.png": (1280, 800)}.items():
        assert struct.unpack_from(">II", (HERE / name).read_bytes(), 16) == size, f"{name} has another size"
    assert (folder / PICTURE).read_bytes()[:4] in (b"MM\0*", b"II*\0"), "the picture is no TIFF"


if sys.argv[1:] == ["write"]:
    write()
elif len(sys.argv) == 3 and sys.argv[1] == "check":
    check(pathlib.Path(sys.argv[2]))
else:
    sys.exit(__doc__)
