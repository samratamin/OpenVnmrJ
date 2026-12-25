# RustNMRJ license and distribution

OpenVnmrJ's main project is licensed under Apache 2.0. The license allows
Rust adaptations and distribution in source and binary form, subject to its
redistribution conditions. Keep the full license, identify changed files,
retain relevant attribution in the source, and include applicable upstream
notices. RustNMRJ declares Apache 2.0 in Cargo and records its OpenVnmrJ
provenance in [NOTICE.md](NOTICE.md).
[OpenVnmrJ licensing statement](https://openvnmrj.org/LICENSE/).
[Apache License, section 4](https://www.apache.org/licenses/LICENSE-2.0#redistribution).

## Scope

This review covers the RustNMRJ source in this directory, its locked
native dependencies, and the current macOS arm64 and Linux x86-64
workstation layout. OpenVnmrJ lists Xrecon separately under GPLv3 and
identifies GPL conditions when linking the legacy software to GSL. The
inherited tree also contains separate licenses under `src/aslmirtime`
and for ESMFT in `src/biopack/manual/LICENSE_ESMFT`. The ESMFT notice
limits use and requires the authors' permission for redistribution. Those
paths retain their own terms. The standalone RustNMRJ app neither links nor
bundles those programs. The optional reference adapter runs a local legacy
installation as a separate executable.
[OpenVnmrJ licensing statement](https://openvnmrj.org/LICENSE/).

Supporting the original wire protocol leaves the firmware resident on the
instrument. OpenVnmrJ identifies the spectrometer console software as
outside its open-source release. The RustNMRJ executable and its packages
do not contain those firmware images, proprietary Agilent installers, or
private site libraries.
[OpenVnmrJ project notes for spectrometer users](https://openvnmrj.org/about/).

## Package the notices with the executable

Run the collector with Python 3.11 or later and the same Cargo toolchain
and target used to build the app. It uses the locked dependency tree and the sources in the local
Cargo cache. It writes the Apache license, project attribution, Cargo
dependency license texts, embedded font notices, and Rust standard-library
notices into the package. The collector includes the exact unmodified
Cargo source archive for the MPL-2.0 dependency `option-ext`. The archive
is linked from the dependency entry in `THIRD_PARTY_NOTICES.txt` with the
SHA-256 checksum verified against `Cargo.lock`.
[MPL 2.0, section 3.2](https://www.mozilla.org/en-US/MPL/2.0/).

```sh
# Run from rustnmrj with the build toolchain in PATH.
python3 tools/package_licenses.py aarch64-apple-darwin \
  target/RustNMRJ.app/Contents/Resources/licenses \
  --zig target/RustNMRJ.app/Contents/Resources/psg-compiler
python3 tools/package_licenses.py x86_64-unknown-linux-gnu \
  target/ubuntu-26.04-x86_64/licenses \
  --zig target/ubuntu-26.04-x86_64/psg-compiler
```

Omit the Zig option when distributing an app without a bundled compiler.
Create the Linux notices in the Linux build environment so the collector
has its Linux-specific Cargo artifacts and the correct distribution
copyright files. Copy the resulting `licenses` directory alongside the
Linux executable. Place the notices in the macOS bundle before signing it.
The complete `licenses` directory belongs with the executable when archiving
or transferring a build.

The crates include the default egui fonts and Apple SDK-derived bindings.
Font copyright and license files are included in the notice bundle. The
macOS binary links to system frameworks and the app does not ship Apple's
SDK files. The objc2 upstream notice flags an Apple SDK licensing question
about its generated bindings. Retain that notice and check the Apple
developer terms that apply to the intended binary distribution.
[objc2 upstream licensing notice](https://github.com/madsmtm/objc2/blob/d7d2fa23ceaa5e6096c923b081040e5d81b3b9df/LICENSE.md).
[Apple Xcode and SDK agreement](https://www.apple.com/legal/sla/docs/xcode.pdf).

When shipping the bundled Zig 0.14.1 PSG compiler, retain its upstream
distribution and license files under `psg-compiler`, including code and
notices under `lib`. The compiler remains a separate executable, and its
included LLVM and system library material has its own licensing. The collector
checks the bundled version so the distribution includes the notices for that build.
[Zig 0.14.1 source and license](https://github.com/ziglang/zig/tree/0.14.1).
[LLVM licensing policy](https://llvm.org/docs/DeveloperPolicy.html#new-llvm-project-license-framework).

This review does not grant rights in externally supplied pulse programs,
shape libraries, probe calibrations, datasets, or instrument software.
Use and redistribution of those assets depend on their own licenses.
