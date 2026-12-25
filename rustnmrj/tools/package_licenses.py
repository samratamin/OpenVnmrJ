#!/usr/bin/env python3
"""Collect license notices for the locked RustNMRJ app and its built-in fonts."""

import argparse
from hashlib import sha256
import json
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tomllib
import xml.etree.ElementTree as ET

ROOT = Path(__file__).resolve().parents[1]
NOTICE_NAME = re.compile(r"^(licen[cs]e|copying|copyright|notice|authors|unlicense)", re.I)
PACKAGE_NAME = re.compile(r"^([^ ]+) v([^ ]+)")
COPYRIGHT_COMMENT = re.compile(r"<copyright(?:\s[^>]*)?>.*?</copyright>", re.I | re.S)
FONT_FILES = ("Hack-Regular.txt", "OFL.txt", "UFL.txt", "emoji-icon-font-mit-license.txt")


def run(*args):
    return subprocess.run(args, cwd=ROOT, check=True, text=True, stdout=subprocess.PIPE).stdout


def read_text(path):
    return path.read_bytes().decode("utf-8", "replace").strip()


def packages_for(target):
    metadata = json.loads(
        run("cargo", "metadata", "--format-version", "1", "--locked", "--offline",
            "--filter-platform", target)
    )
    tree = run(
        "cargo", "tree", "--locked", "--offline", "--target", target,
        "--edges", "normal,build", "--prefix", "none", "--format", "{p}",
    )
    resolved = {match.groups() for line in tree.splitlines() if (match := PACKAGE_NAME.match(line))}
    return sorted(
        (package for package in metadata["packages"]
         if package["source"] and (package["name"], package["version"]) in resolved),
        key=lambda package: (package["name"], package["version"]),
    )


def crate_notices(package, overrides):
    path = Path(package["manifest_path"]).parent
    name = package["name"]
    version = package["version"]
    identifier = f"{name} {version}"
    notices = {}

    for item in sorted(path.iterdir()):
        if item.is_file() and NOTICE_NAME.match(item.name):
            notices[f"Crate {item.name}"] = read_text(item)
        elif item.is_dir() and item.name.lower() == "licenses":
            for notice in sorted(item.rglob("*")):
                if notice.is_file():
                    notices[f"Crate {notice.relative_to(path)}"] = read_text(notice)
    license_file = package.get("license_file")
    if license_file and (path / license_file).is_file():
        notices[f"Crate {license_file}"] = read_text(path / license_file)

    if name == "epaint_default_fonts":
        for filename in FONT_FILES:
            notices[f"Font {filename}"] = read_text(path / "fonts" / filename)

    # Protocol XML can carry MIT, Khronos or other attribution text in addition
    # to the surrounding Rust generator's package license.
    if name.startswith("wayland") or name == "khronos_api":
        company_notices = set()
        for xml in path.rglob("*.xml"):
            text = read_text(xml)
            for raw_comment in COPYRIGHT_COMMENT.findall(text):
                try:
                    company_notices.add("\n".join(
                        line.strip() for line in ET.fromstring(raw_comment).itertext()
                    ).strip())
                except ET.ParseError:
                    company_notices.add(raw_comment)
            for comment in re.findall(r"<!--(.*?)-->", text, re.S):
                if "copyright" in comment.lower() and (
                    "permission" in comment.lower() or "license" in comment.lower()
                ):
                    company_notices.add(comment.strip())
        for index, notice in enumerate(sorted(company_notices), start=1):
            notices[f"Protocol definition notice {index}"] = notice

    reviewed = overrides.get(identifier, {})
    for file, url in reviewed.items():
        notices[url] = read_text(ROOT / "licenses" / "upstream" / file)

    if not any(key.startswith("Crate ") for key in notices) and not reviewed:
        license = package.get("license")
        if license == "Apache-2.0" and name in {
            "cdr-encoding", "cdr-encoding-size", "cdr-encoding-size-derive",
        }:
            notices["Apache-2.0 text for the crate's declared license"] = read_text(ROOT / "LICENSE")
        elif name == "dispatch" and version == "0.2.0" and license == "MIT":
            # Cargo.toml identifies Steven Sheldon and declares MIT. The
            # original published dispatch release has no separate license file.
            notices["MIT text and published dispatch attribution"] = read_text(
                ROOT / "licenses" / "dispatch-0.2.0-MIT.txt"
            )
        else:
            raise SystemExit(f"Missing original license text for {identifier}")

    if identifier in {"objc2 0.6.5", "block2 0.6.2", "objc2-foundation 0.3.2"}:
        notices["MIT terms referenced in the upstream objc2 license"] = read_text(
            ROOT / "licenses" / "MIT.txt"
        )
    elif reviewed and any(item.endswith("LICENSE.md") for item in reviewed):
        notices["Apache-2.0 terms available for this crate"] = read_text(ROOT / "LICENSE")

    return notices


def ship_mpl_source(package, folder, checksum):
    path = Path(package["manifest_path"]).parent
    filename = f'{package["name"]}-{package["version"]}.crate'
    archive = path.parents[2] / "cache" / path.parent.name / filename
    if not archive.is_file():
        raise SystemExit(f"Missing exact Cargo source archive for {filename}")
    source = archive.read_bytes()
    digest = sha256(source).hexdigest()
    if digest != checksum:
        raise SystemExit(f"Cargo.lock checksum does not match corresponding source {filename}")
    destination = folder / "source"
    destination.mkdir(exist_ok=True)
    (destination / filename).write_bytes(source)
    return f"Corresponding source: source/{filename} (Cargo.lock SHA-256 {digest})"


def ship_rust_runtime_notices(folder):
    sysroot = Path(run("rustc", "--print", "sysroot").strip())
    docs = sysroot / "share" / "doc" / "rust"
    if (docs / "COPYRIGHT-library.html").is_file():
        runtime = folder / "rust-runtime"
        runtime.mkdir(exist_ok=True)
        for name in ("COPYRIGHT-library.html", "COPYRIGHT.html"):
            if (docs / name).is_file():
                shutil.copyfile(docs / name, runtime / name)
        if (docs / "licenses").is_dir():
            shutil.copytree(docs / "licenses", runtime / "licenses", dirs_exist_ok=True)
        return "Rust standard library: rust-runtime/COPYRIGHT-library.html"
    packages = sorted(Path("/usr/share/doc").glob("libstd-rust-[0-9]*/copyright"))
    if packages:
        runtime = folder / "rust-runtime"
        runtime.mkdir(exist_ok=True)
        for copyright_file in packages:
            shutil.copyfile(copyright_file, runtime / f"{copyright_file.parent.name}-copyright.txt")
        return "Rust standard library: rust-runtime/libstd-rust-*-copyright.txt"
    raise SystemExit(f"Could not locate the installed Rust standard-library notices in {sysroot}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("target", help="Cargo target triple used for the executable")
    parser.add_argument("output", type=Path, help="License directory shipped with the executable")
    parser.add_argument("--zig", type=Path, help="The upstream Zig 0.14.1 compiler directory if bundled")
    args = parser.parse_args()
    if args.zig:
        if not (args.zig / "LICENSE").is_file():
            raise SystemExit("The bundled Zig distribution must include its original LICENSE")
        version = run(str(args.zig.resolve() / "zig"), "version").strip()
        if version != "0.14.1":
            raise SystemExit(f"The bundled compiler is Zig {version}. Supply notices for that version.")
    args.output.mkdir(parents=True, exist_ok=True)

    checked_in = json.loads((ROOT / "licenses" / "upstream-notices.json").read_text())
    overrides = {package: entry["files"] for entry in checked_in.values() for package in entry["packages"]}
    locked = tomllib.loads((ROOT / "Cargo.lock").read_text())
    checksums = {
        (package["name"], package["version"], package.get("source")): package.get("checksum")
        for package in locked["package"]
    }
    license_texts = {}
    packages = []
    for package in packages_for(args.target):
        name, version = package["name"], package["version"]
        identifier = f"{name} {version}"
        license = package.get("license") or f'license file {package["license_file"]}'
        package_lines = [
            identifier, f"Declared license: {license}", f"https://crates.io/crates/{name}/{version}"
        ]
        authors = [author.split("<", 1)[0].strip() for author in package.get("authors", [])]
        if authors:
            package_lines.append("Published authors: " + ", ".join(authors))
        if "MPL-2.0" in license:
            checksum = checksums.get((name, version, package["source"]))
            package_lines.append(ship_mpl_source(package, args.output, checksum))
        for origin, text in sorted(crate_notices(package, overrides).items()):
            if text:
                index = license_texts.setdefault(text, len(license_texts) + 1)
                package_lines.append(f"Notice {index}: {origin}")
        packages.append("\n".join(package_lines))

    runtime = ship_rust_runtime_notices(args.output)
    content = [f"RustNMRJ third-party notices for {args.target}", runtime]
    if args.zig:
        shutil.copytree(ROOT / "licenses" / "compiler", args.output / "compiler", dirs_exist_ok=True)
        content.append("Bundled Zig 0.14.1: ../psg-compiler/LICENSE and compiler/README.md.")
    content.append("The license texts below are indexed by their original components.")
    content.extend(packages)
    content.extend(f"NOTICE {index}\n{'=' * 72}\n{text}" for text, index in license_texts.items())
    (args.output / "THIRD_PARTY_NOTICES.txt").write_text("\n\n".join(content) + "\n", encoding="utf-8")
    for name in ("LICENSE", "NOTICE.md", "LICENSE-REVIEW.md"):
        shutil.copyfile(ROOT / name, args.output / name)
    print(f"Wrote {len(packages)} Cargo dependency entries and {len(license_texts)} notice texts to {args.output}")


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError as exc:
        sys.exit(exc.returncode)
