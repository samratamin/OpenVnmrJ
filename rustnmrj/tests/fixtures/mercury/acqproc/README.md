# Original Mercury Acqproc fixtures

The Linux x86-64 `s2pul` outputs were captured from OpenVnmrJ's
`src/kpsglib/s2pul.c` and `src/kpsg` with `MERCURY`, `LINUX`, and the
original production parameter-pipe ABI. The harness forced `is_newacq()`
to return zero, redirected `sendasync` to a local file, and made direct
socket access, shell execution and installed acquisition daemon calls
fail. It ran in an Ubuntu container with networking disabled.

| Capture | `p1` | `pw` | `d2` | `sw` | `np` | `nt` |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| baseline | 3 µs | 7 µs | 3 ms | 10 kHz | 1,024 | 8 |
| timing | 7 µs | 11 µs | 5 ms | 20 kHz | 2,048 | 4 |

The inputs used the adjacent Mercury `native/base.par`, `native/conpar`
and `native/global` as seeds. Both used a fresh foreground `go`, idle
sample automation, explicit shutdown flags, one receiver and no array.
Two independent baseline runs produced identical `.Code` bytes. The queue
captures normalize only the scratch path in field 5 to `exp1/acqfil/run`.
This fixture covers first-generation Acqproc, separately from the
Mercury-VX broker and firmware protocol.
