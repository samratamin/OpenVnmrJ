# Mercury compiled program fixture

The original OpenVnmrJ Mercury C PSG (`kpsg`) compiled stock `s2pul.c` with
the Mercury-VX/Mercuryplus interpreter revision and a two-channel test
configuration. The offline Ubuntu build omitted host IPC initialization and
queue submission. The TCP simulator checks the original payloads and
returns test FID data.
