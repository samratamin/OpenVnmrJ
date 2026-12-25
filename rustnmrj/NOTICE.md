# RustNMRJ notices

RustNMRJ incorporates and adapts material from OpenVnmrJ, copyright 2015
University of Oregon and other contributors identified in the original files.
That material was modified for the RustNMRJ workstation. The Apache License,
Version 2.0 applies to the RustNMRJ code incorporating that material. See
[LICENSE](LICENSE) and [the OpenVnmrJ license statement](https://openvnmrj.org/LICENSE/).

## Adapted OpenVnmrJ sources

The source paths in this table are in the upstream OpenVnmrJ tree. The Rust
files carry change notices. Upstream copyright, author, and attribution
notices in the original files continue to apply where relevant.

| RustNMRJ area | OpenVnmrJ sources |
| --- | --- |
| 400-MR and DDR host acquisition | `src/nvpsg/ACode32.h`, `Bridge.cpp`, `Console.cpp`, `DDRController.cpp`, `MasterController.cpp`, `RFController.cpp`, `aptable.c`, `lc.h`, the controller message definitions in `src/nvacq`, and the transfer workers in `src/nvsendproc` and `src/nvrecvproc` |
| INOVA and Mercury host acquisition | `src/psg`, `src/psglib`, `src/kpsg`, `src/kpsglib`, `src/vwacq`, and the workstation transfer and communications sources |
| Liquid-state pulse programming | `src/psglib`, `src/nvpsg/chempack.h`, `src/psg/wetfuncs.c`, and the NVPSG controller sources above |
| Solid-state pulse programming | `src/solidspack/psglib` and `src/nvpsg/solidelements.h`, `soliddutycycle.h`, `solidobjects.h`, `solidpulses.h`, `solidstates.h`, `solidmpseqs.h`, `solidhhdec.h`, `solidchoppers.h`, and `pboxpulse.h`. See the matching stock sequence for its author credits and publication citations, including D. Rice and the credited sequence contributors. |
| VNMR commands, datasets, and processing | `src/vnmr`, `src/vnmrbg`, `src/3D`, `src/common/maclib`, and `src/solidspack/maclib`, including the MQMAS shearing and STMAS referencing macros |
| Differential test fixtures | Fixture READMEs describe the original OpenVnmrJ compilers, example inputs, and generated records. See the corresponding upstream program or asset for its notices. Test fixtures stay in the source tree. |

RustNMRJ identifies its relationship to OpenVnmrJ for attribution and
compatibility. It is an independent workstation project.

## Separately licensed material

The native RustNMRJ app uses Rust dependencies and does not include the
OpenVnmrJ Xrecon or ASL-MRItime code, GSL, the ESMFT software, or Agilent
console firmware. The optional reference-runtime feature launches an
existing local OpenVnmrJ installation for comparison. The terms of that
installation and its optional components apply to its own redistribution.
The inherited OpenVnmrJ tree retains the original components and their
separate notices.

Binary distributions include the license notices and source availability
information in the accompanying `licenses` directory. The default GUI fonts
have their own licenses. A distribution that includes Zig also retains its
upstream files and notices under `psg-compiler`. See [LICENSE-REVIEW.md](LICENSE-REVIEW.md)
for the packaging instructions and the scope of the review.
