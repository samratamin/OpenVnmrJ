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
