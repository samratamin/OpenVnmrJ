# OpenVnmrJ component map

The repository contains several generations of console support in one release.
This map identifies where work belongs and which boundaries RustNMRJ uses.
The directory listing is an inventory of source areas, not a claim that every
included experiment, binary asset, or vendor device has been validated.

| Area | Source groups | Replacement boundary |
| --- | --- | --- |
| Desktop and administrative UI | `vnmrj`, `admin`, `layouts`, `languages`, `dialog`, `jaccount`, `jplot`, `vjmol`, `managedb`, `vobj`, `shuffler`, `web` | Replace desktop workflows and the Java launch path. Preserve needed experiment templates and local permissions. Retire persona selection as a desktop prerequisite. |
| Processing and data | `vnmrbg`, `vnmr`, `magic`, `yacc`, `Asp`, `aip`, `ib`, `cgl`, `3D`, `ddl`, `stat`, `bin`, `bin_image`, `backproj`, `xrecon`, `aslmirtime`, `lcpeaks`, `dicom_fdf`, `dicom_store` | VNMR files and macros form the compatibility surface. Confirm axes, phases, integrals, and numerical results against archived data before replacing scientific processing. |
| Pulse-sequence compilation | `psg`, `nvpsg`, `kpsg`, `psglib`, `ipsglib`, `kpsglib`, `ampfit` | Rust compiles supported INOVA experiments and 400-MR `s2pul`, `COSY`, `gCOSY`, `DQCOSY`, `gDQCOSY`, `NOESY`, `ROESY`, `TOCSY`, `zTOCSY`, `HSQC`, `gHSQC`, `gHSQCAD`, `HMQC`, `gHMQC`, `gHMBC`, `gHMBCAD`, `HOMO2DJ`, `HETERO2DJ`, custom C sequences with runtime loop counts, real-time conditionals, table arithmetic and `loadtable`, centered hard and shaped pulses with two phase tables, carrier changes, receiver and RF spare-line switching, optional parameter and array reads, saved Pbox waveforms, rotor triggers and explicit acquisition through a bounded WebAssembly runtime, and stock solids `onepul`, `onepuldpth`, `hahnecho1d`, `ssecho1d`, `exsy2d`, `wisetancp2d`, `onepultoss`, `twopul`, `satrec1d`, `onepulHrr`, `onepult1rho`, `hetcortancp2d`, `hetcorlgcp2d`, `cpinad2d`, `onepulcpm`, and `tancpx`, `tancpxecho`, `tancpxhahnecho`, `tancpxt1`, `tancpht1`, `tancpxt1rho`, `tancpht1rho`, `tancpxflip`, `tancpxedit`, `tancpxtoss`, and `tancpxtoss5` with TPPM or SPINAL, plus the MQMAS and STMAS families and 1D `onepuldfs`, `onepulsfs`, `hahnechodfs1d`, `phasetest`, `trapdor1d`, `qcpmg1d`, `cpcpmg1d`, and `tancpechocpmg1d`, `tancpxcpm` with cosine phase-modulated decoupling and `tancpxfslg` with proton FSLG during acquisition. The 400-MR startup and receiver records use the native site parameter loader, with byte comparisons against the original compilers. Native two-channel VNMRS shares the original 400-MR VARDDS compilation path. DD2 and 400-MR DD2 select iCAT from the effective firmware ID. Coverage includes the liquid sequences listed in the README, `onepul`, `hahnecho1d`, `onepuldpth`, `onepultoss`, `ssecho1d`, `tancpx`, `tancpxecho`, `twopul`, `exsy2d`, `mqmas3qdfsspltse2d`, and `stmas2d`. Bounded custom C PSG covers the verified iCAT RF power steps and ordinary two- and three-tick delays. External-trigger instructions remain limited to the verified VARDDS profile. On the verified unpaired three-transmitter 400-MR site, the original Solidspack onepuldec2 C source compiles from saved parameters and archives the RF2 and RF3 channel labels. The original Solidspack tancpxdec2 C source also compares constant and tangent-ramped HX contact with dual-frequency readout. The original decorcptan2d C source adds States YX contact with concurrent verified RF2 decoupling, typed timing metadata and resume of the command macro after CURRENT is updated. Mercury-VX and Mercuryplus compile H1 and direct C13 `s2pul` and absolute-value `COSY` on the verified 300 MHz two-channel analog profile. The first-generation Mercury inspector compiles fresh single-FID `s2pul` locally on the verified two-channel analog profile, including the older low-core and A-code format. Other DDR and Mercury experiments still use original compiled assets. |
| Acquisition transport and workers | `acqproc`, `expproc`, `infoproc`, `recvproc`, `sendproc`, `ncomm`, `procproc`, `nacqi`, `atproc`, `nautoproc`, `nvexpproc`, `nvinfoproc`, `nvrecvproc`, `nvsendproc`, `masproc`, `roboproc` | Rust implements supported TCP downloads and FID return for INOVA and Mercury-VX / Mercuryplus, plus DDS download, abort, and FID return for 400-MR and DDR. Native write paths currently run on simulators. The first-generation Mercury Acqproc host interface has a separate loopback reference for queue, abort and status subscription. |
| Console and firmware packaging | `inova`, `mercury`, `ddr`, `vwacq`, `vwauto`, `kvwacq`, `xracq`, `nvacq`, `nvflash`, `bootpd.rh51`, `arm` | The firmware, boot procedure, transport version, and tested console image belong to the installed family. The Rust desktop does not implement firmware flashing. |
| Probes, shims, and accessories | `apt`, `apt_32_MMI`, `probeid`, `vjclient`, `gxyzshim`, `Gilson`, `LCNMR`, `cryo`, `cryomon` | Map available controls to each installed accessory. Confirm behavior on the configured console and probe before replacing each control panel. |
| Experiment packs and automation | `common`, `biopack`, `biosolidspack`, `solidspack`, `IMAGE`, `DOSY`, `craft`, `autotest`, `tcl`, `veripulse`, `stars` | Include existing macros, parameter sets, experiment definitions, and calibration assets in compatibility testing. Choose representative liquid and solid-state workflows for each console configuration. |
| Installer and test infrastructure | `scripts`, `patch`, `macos`, `passwd`, `p11`, `license`, `dialog`, `gif`, `vjqa` | Preserve the existing installation on acquisition hosts. Audit permissions and regulated or multi-operator workflows separately before claiming compatibility. |

## Workstation entry points

- `src/scripts/makeuser.sh` creates the VNMR user tree and prepares the
  experiment directories and global parameters. RustNMRJ creates an isolated
  subset needed by the background runtime, under the current OS login.
- `src/scripts/setNIC.sh` and `setacq.sh` configure the host interface, boot
  services, and acquisition startup. Keep this initial privileged operation
  separate from normal workstation use.
- `src/scripts/startStopProcs.sh` starts the installed acquisition service.
  `acqqueue/acqinfo2` advertises host IPC. Publication can precede a working
  DDR console connection.
- `src/vnmr/go.c` and `src/vnmr/acqfuncs.c` implement native VNMR submission
  and abort. `src/psg` and `src/psglib` define the original pulse compiler and
  sequence programs. RustNMRJ compiles supported `s2pul`, COSY, and custom
  hard-pulse source from saved parameters and console calibration. It accepts
  compiled bundles and writes returned VNMR data through the INOVA protocol.
  Its console controls use the firmware X-parser and the CM MAS serial protocol.
  The optional bridge retains `Vnmrbg -mback` for the reference console paths.
- `src/vnmr/data.h` defines VNMR file and block layout. Raw FIDs use
  interleaved samples even in files whose complex status bit is absent.
  The desktop displays individual traces, and its native 2D path reconstructs
  phase-paired hypercomplex spectra with Fourier processing in F1 and F2.

- `src/vnmrbg/smagic.c` exposes a persistent stream through the existing
  interpreter for reference comparisons. The Rust MAGICAL runner evaluates
  a subset of the command and macro language and waits for background archive
  and transform operations before executing dependent statements.

## Live qualification

For a target instrument, capture its console family, software build, probe and
accessory configuration, and calibration provenance. Compare an archived
liquid experiment and an archived solid-state experiment against current
OpenVnmrJ. At the workstation, verify acquisition status, a successful
submission and returned dataset, native abort, and failure behavior when the
console is unavailable. Add hardware setup and status controls only as their
matching legacy behavior is verified.
