# INOVA PSG reference data

`13C-programmed.par` uses the original `s2pul.c` with `dm='nny'`, `dmm='p'`,
and the checked-in OpenVnmrJ `waltz16.DEC` pattern. `hostshape-decoupled.par`
uses the same decoupler settings with `psglib/hostshape.c` and
`HostShape.RF` on the observe channel. The simulator compares A-codes,
tables, real-time parameters, and the waveform load bytes from both boards.

The `run.Code`, `run.RTpars`, and `run.Tables` files came from the OpenVnmrJ C PSG and shipped `s2pul.c`. The Linux reference build used `PSG_LC` and `NESSIE`, with experiment queue submission disabled. The base `procpar` derives from the shipped `src/common/parlib/s2pul.par` and uses 1,024 real points, eight scans, and a 10 kHz sweep. Console and lock parameters are test calibration values. The program is used as a simulator oracle.

Each variant starts with the base configuration. The Rust test lists the parameter changes for the variant and compares the console payloads byte for byte. The C `.Code` format includes a host-side record header and padding outside the firmware payload. `.Tables` starts with a host-side offset table. Tests compare the decoded payloads.

`d2-array.par` and `d2-array` compare the first and second code sets of a saved two-element delay array, including the original per-FID initialization and experiment-completion signal.


`COSY.par` starts from the same calibrated INOVA parameters and runs the stock
`COSY.c` absolute-value pulse sequence at three indirect increments. In the
test-only C build, optional Chempack helpers for purge, saturation, steady
state and CPMG were replaced by abort stubs. Those branches were disabled in
the saved parameters. The reference compares all three A-code blocks,
including the odd-increment phase change, and both firmware data tables.


`13C-direct.par` records the original low-band observe and high-band H1
standby routing for a one-pulse carbon experiment. `hostecho.par` records the
same C compiler's output for the custom source in `psglib/hostecho.c`.
`vt-oxford` records an active 30.1 °C target with a 45-second regulation
timeout and hard VT interlock on the Oxford configuration.


`COSY-gradient.par` enables the shipped steady-state z-gradient preparation,
automatic RF-band selection, and C13 standby. Its C reference substitutes
the stock Chempack steady-state routine while keeping the other unused
optional functions stubbed. The paired reference and simulator fixtures check the gradient reset
after each acquisition.


`hostshape.par` is a C PSG reference for the custom `hostshape.c` sequence.
`HostShape.RF` exercises phase, amplitude, and dwell values. The test compares
the A-code and every byte of the separate waveform download. `13C-cw.par`
checks the C PSG's proton decoupler gate and power changes during a carbon
acquisition. Both complete simulated acquisitions from the saved parameters.

`COSY-explicit-d2.par` was compiled by the original INOVA C PSG with
`array='d2'`, `ni=3`, and a saved three-value delay array. The second
and third saved values differ from the regular indirect spacing.
OpenVnmrJ regenerates them from the first value and `sw1`; the native
test compares all three A-code blocks and the receiver data with the
original acquisition in simulation.

`COSY-oncarrier.par`, `COSY-offset.par`, `COSY-cpmg.par`, and
`COSY-rf2-preparation.par` were compiled from the unmodified OpenVnmrJ
`COSY.c` and `chempack.h`. They cover hard presaturation, frequency and
power restoration, gradient preparation, and the original CPMG phase
and loop count. The combined RF2 case also verifies acquisition abort
and preservation of the completed FID.

`COSY-pts-step.par` sets separate 2 Hz and 5 Hz synthesizer increments.
The original INOVA COSY includes off-grid base carriers and an off-grid
presaturation offset. The test compares initial tuning, the saturation
carrier, and the restored observe frequency on the second transmitter.
