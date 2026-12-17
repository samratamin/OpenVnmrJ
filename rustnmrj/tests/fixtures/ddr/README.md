# 400-MR compiled program fixture

`400mr-s2pul.par` contains unmodified compiled controller records from the
original OpenVnmrJ NVPSG for stock `s2pul.c` and `conpar.400mr`. The offline
Ubuntu C PSG build omitted host IPC initialization and queue submission.
Its inputs use test values and its output exists to compare download bytes
in the RTPS simulator. The DDR abort test uses generated packets to force a
fragmented download and save one complete FID before abort.

`400mr-cosy.par` uses the same offline original NVPSG with stock `COSY.c`
in absolute-value acquisition mode at three indirect increments. The
simulator compares each controller buffer with the original compiled bytes
and returns three FIDs for Rust's native 2D processing.

`400mr-s2pul-mixed.par` and `400mr-s2pul-long.par` were compiled by the same
offline NVPSG. The mixed experiment uses `d1=0.43`, `d2=0.016`, `nt=24`,
`p1=10`, `pw=14`, `rof1=8`, and `rof2=12`. The long-delay experiment uses
`d1=1.2`, `d2=0.9`, `nt=19`, `p1=4.1`, and `bs=0`. The Rust timing compiler
uses the base fixture's static calibration. Tests compare the resulting
startup, per-scan, and low-core buffers for all six controllers with the
originals before an RTPS simulator test downloads the mixed sequence.
