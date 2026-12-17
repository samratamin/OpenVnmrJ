# INOVA PSG reference data

The `run.Code`, `run.RTpars`, and `run.Tables` files came from the OpenVnmrJ C PSG and shipped `s2pul.c`. The Linux reference build used `PSG_LC` and `NESSIE`, with experiment queue submission disabled. The base `procpar` derives from the shipped `src/common/parlib/s2pul.par` and uses 1,024 real points, eight scans, and a 10 kHz sweep. Console and lock parameters are test calibration values. The program is used as a simulator oracle.

Each variant starts with the base configuration. The Rust test lists the parameter changes for the variant and compares the console payloads byte for byte. The C `.Code` format includes a host-side record header and padding outside the firmware payload. `.Tables` starts with a host-side offset table. Tests compare the decoded payloads.

`d2-array.par` and `d2-array` compare the first and second code sets of a saved two-element delay array, including the original per-FID initialization and experiment-completion signal.
