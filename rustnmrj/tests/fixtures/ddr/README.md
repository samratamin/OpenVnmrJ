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

The native 400-MR compiler uses `400mr-s2pul.par` as the H1 calibration for
`400mr-cosy-native.par` (three indirect increments), `400mr-cosy-five.par`
(five increments and different timing and block settings), and the saved
custom `hostecho` and `hostshape` sequences. `400mr-128-cal.par` is the
matching H1 calibration for the 128-point `400mr-cosy.par` experiment.

`400mr-carbon-cal.par` is the matching C13 startup calibration for
`400mr-onepul-tppm.par` and `400mr-onepul-spinal.par`. The firmware buffers
came from the stock `solidspack/psglib/onepul.c` and the shipped
`solidspack/parlib/Onepul.par` with reference RF powers, widths, and delays.
The TPPM example uses fine powers 2200 and 1000 for observe and decouple.
The independent SPINAL example uses 1800 and 860 and a different pulse,
decoupler clock, receiver timing, and transient count. The simulator also
reproduces these records by changing the TPPM experiment's saved settings
to SPINAL when it starts the job.

The custom fixtures use the exact source in `psglib` and waveform in
`shapelib`. The test compares all firmware bytes, including DDS pattern
records, and decodes the corresponding uploaded FIDs. The COSY abort case
uses the original master1 exception encoding in the FID status block.
