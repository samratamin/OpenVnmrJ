#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Assemble a relocatable RustNMRJ desktop package from a built executable."""

import argparse
import os
from pathlib import Path
import plistlib
import shutil
import subprocess
import sys
import tempfile

if sys.version_info < (3, 11):
    raise SystemExit("RustNMRJ packaging requires Python 3.11 or newer")
import tomllib

ROOT = Path(__file__).resolve().parents[1]
DESKTOP_ASSETS = (
    "fidlib/fid1d.fid/fid", "fidlib/fid1d.fid/log",
    "fidlib/fid1d.fid/procpar", "fidlib/fid1d.fid/text",
    "maclib/getdim", "maclib/getppm", "maclib/isreal", "maclib/isstring", "maclib/rtppar",
    "parlib/PROTON.par/procpar", "parlib/PROTON.par/text",
    "parlib/COSY.par/procpar", "parlib/COSY.par/text",
    "parlib/Settancpx.par/procpar", "parlib/Settancpx.par/text",
    "shapelib/gauss.RF",
)


def copy_assets(destination):
    source = ROOT.parent / "src" / "common"
    for name in DESKTOP_ASSETS:
        target = destination / name
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(source / name, target)


def verify_executable(executable, architecture, mac):
    with executable.open("rb") as program:
        header = program.read(20)
    if mac:
        expected = {"aarch64": 0x0100000C, "x86_64": 0x01000007}.get(architecture)
        matched = header[:4] == b"\xcf\xfa\xed\xfe" and int.from_bytes(header[4:8], "little") == expected
    else:
        expected = {"aarch64": 183, "x86_64": 62}.get(architecture)
        matched = header[:6] == b"\x7fELF\x02\x01" and int.from_bytes(header[18:20], "little") == expected
    if not matched:
        raise SystemExit(f"{executable} does not match the {architecture} package target")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("target", help="Cargo target triple used for the executable")
    parser.add_argument("executable", type=Path, help="Built RustNMRJ program")
    parser.add_argument("output", type=Path, help="New .app bundle or Linux package directory")
    parser.add_argument("--zig", type=Path, help="Complete upstream Zig 0.14.1 distribution")
    args = parser.parse_args()

    mac = args.target.endswith("-apple-darwin") and sys.platform == "darwin"
    linux = args.target.endswith("-unknown-linux-gnu") and sys.platform == "linux"
    if not (mac or linux):
        parser.error("Run the packager on the same operating system as the Cargo target")
    if mac and args.output.suffix != ".app":
        parser.error("Use a .app destination for macOS")
    if args.output.exists() or args.output.is_symlink():
        parser.error(f"Choose a new output directory. {args.output} already exists")
    if not args.executable.is_file() or not os.access(args.executable, os.X_OK):
        parser.error(f"Missing runnable build at {args.executable}")
    architecture = args.target.split("-", 1)[0]
    verify_executable(args.executable, architecture, mac)
    args.output.parent.mkdir(parents=True, exist_ok=True)

    with tempfile.TemporaryDirectory(prefix=".rustnmrj-", dir=args.output.parent) as temporary:
        package = Path(temporary) / args.output.name
        resources = package / "Contents" / "Resources" if mac else package
        programs = package / "Contents" / "MacOS" if mac else package
        programs.mkdir(parents=True)
        resources.mkdir(parents=True, exist_ok=True)
        shutil.copy2(args.executable, programs / "rustnmrj")
        copy_assets(resources / "vnmr-resources")

        notices = [sys.executable, str(ROOT / "tools" / "package_licenses.py"),
                   args.target, str(resources / "licenses")]
        if args.zig:
            origin = args.zig.resolve(strict=True)
            verify_executable(origin / "zig", architecture, mac)
            for relative in ("LICENSE", "lib/std/std.zig", "lib/compiler_rt.zig", "lib/include/stdint.h"):
                resource = origin / relative
                if not resource.is_file() or not os.access(resource, os.R_OK):
                    parser.error(f"The Zig distribution is missing a readable {relative}")
            for asset in origin.rglob("*"):
                if asset.is_symlink() and (
                    asset.readlink().is_absolute()
                    or not asset.resolve(strict=True).is_relative_to(origin)
                ):
                    parser.error(f"The Zig distribution has a nonportable link at {asset}")
            compiler = resources / "psg-compiler"
            shutil.copytree(origin, compiler, symlinks=True)
            notices.extend(["--zig", str(compiler)])
        subprocess.run(notices, check=True)

        if mac:
            version = tomllib.loads((ROOT / "Cargo.toml").read_text())["package"]["version"]
            with (package / "Contents" / "Info.plist").open("wb") as info:
                plistlib.dump({
                    "CFBundleIdentifier": "org.OpenVnmrJ.RustNMRJ",
                    "CFBundleName": "RustNMRJ",
                    "CFBundleExecutable": "rustnmrj",
                    "CFBundlePackageType": "APPL",
                    "CFBundleShortVersionString": version,
                    "CFBundleVersion": version,
                    "NSHighResolutionCapable": True,
                }, info)
            subprocess.run(["codesign", "--force", "--sign", "-", str(package)], check=True)
        package.rename(args.output)
    print(f"Assembled RustNMRJ at {args.output}")


if __name__ == "__main__":
    main()
