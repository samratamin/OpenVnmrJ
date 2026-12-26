# RustNMRJ parity ledger

This ledger tracks behavior that can be compared with OpenVnmrJ without a
spectrometer. [COMPONENTS.md](COMPONENTS.md) maps the source areas. The
verification history records each tested checkpoint. A matched fixture closes
its stated acceptance case. Full parity
requires closing the remaining software entries and accounting for each
supported console, experiment pack, command and data format.

## Offline software

| Area | Verified or covered | Remaining behavior and acceptance test |
| --- | --- | --- |
| TCP acquisition and FID return | INOVA and Mercury-VX / Mercuryplus implement fresh single-receiver runs. STM uplink warning frames are covered by wire and loopback tests with cumulative blocks, completed FIDs, a true abort acknowledgement, and truncation. Channel-1 CASE notices appear in diagnostics, hardware commands and acquisition logs. Console stop notices stop the remaining fixed transfer and preserve complete FIDs. Stop-then-`SYSTEM_READY` ordering governs subsequent writes. Operator abort requires the wire FID acknowledgement and the matching cleanup notice. Split or briefly delayed terminal frames after the final FID, stale and malformed ready messages, and dropped status connections preserve complete FIDs and keep the reservation until cleanup is confirmed. A split warning can still end normally. | Compare error notices delayed beyond the final data poll and repeated identical faults without a firmware generation ID. Compare recovery across workstation restarts and unrelated external clients. Port WERR/WEXP/WSU callbacks and ordering from `recvproc` and `procproc`. Port resume, interleaving, block-size clearing, and DSP decimation with saved and reconstructed FID comparisons. |
| Stock two-RF 400-MR | The VARDDS profile has original records for 142 of 162 stock Solidspack sequence names. The RTPS simulator exercises COSY streaming, MQMAS, STMAS and hardware abort. Stock absolute-value COSY and gCOSY hard presaturation and RF1-only WET have differential records for 400-MR, 400-MR DD2 and DD2, including on- and off-carrier inputs, odd and even indirect phases and the relaxation floor. The preflight checks a conservative RF1 peak and thermal envelope. | Cover simultaneous C13 WET, CPMG with COSY preparation, shaped presaturation, shaped or alternating gradients, and measured RF amplifier corrections. Compare valid and rejected saved parameters with original controller records. The COSY preflight always enforces the site limit and bounds heat using the waveform peak. Original warn-only and RMS behavior, and broader native PSG thermal coverage, require separate acceptance cases. |
| DDR console topology and PSG | Firmware IDs select VNMRS, 400-MR, DD2 and 400-MR DD2. A synthetic VARDDS site with three transmitters, one DDR and explicit `123` routing matches original NVPSG passive RF3 startup and active `trapdorycpx` with on-carrier constant CP, CW/TPPM/SPINAL/zero-amplitude decoupling and varied RF3 fine power. There are differential records for all 162 stock Solidspack names across the tested VARDDS topologies. The optional RF3 readout in `onepuldec2` and `tancpxdec2`, and paired `decorcptan2d` on-carrier constant CP, have original records for independent RF2 and RF3 window timing, phase, patterns and activity masks. Loopback tests cover unexpected transmitters at initial and subsequent discovery and complete or aborted acquisition. Stock `dcptan` matches original constant on-carrier double-contact timing. The four REDOR1 and REDOR2 sequences match selected original RF1/RF3 timings and phase tables with CW or zero-power mixing, RF3 toggles, unequal pulse widths, zero trains and REDOR2 timing sweeps. Four X/Y INEPT variants match original refocusing and unequal-width pulse centering for direct excitation and calibrated constant on-carrier HY. Native `jmasnca2d` and `jmasnco2d` match saved States phase, constant HY, and matched r-SNOB timing. `fsredor` matches original shape captures for CW or off R evolution, including unequal widths, paired RF1/RF3 offsets and no train. The duty checks cover quantized RF3 waveform wings. The three double-contact 3D sequences match original RAD and SPC5 controller records, including F1/F2 phase indexing, CW and programmed RF2, signed offsets, matched shutoff, and asymmetric calibration. Native `pboxonepul` generates all three saved r-SNOB waveforms on the `123` one-DDR site. The original records cover independent offsets and phase, unequal widths, a saved RF3 offset array and RF2 TPPM, CW or inactive readout. Six additional captures match RF3 `pboxonepul` with original RF2 SPINAL, including programmed and CW boundary values, width arrays and short receiver recovery. The archive and CURRENT retain the original RF2 channel labels and edited Pbox inputs. Simulator abort preserves only complete FIDs. RF3 shape amplitude, coarse power and heat are checked before download. | Compare other RF3 `pboxonepul` waveform families, statuses and additional array layouts. Compare programmed REDOR mixing and the remaining short-train settings against the original before accepting those combinations. Extend verified decoupling combinations and RF3 parameter arrays with original records and per-channel thermal rejection. Compare the remaining INEPT mixing and ramped contacts. Verify ramped and off-carrier CP, other channel maps and RF3 iCAT sites. Compare remaining 3D ramps, offset contacts, sparse sampling, and other saved phase or array modes. Verify physical RF3 qualification separately. |
| DDR dual-receiver archive transport | Plain `go` compiles VARDDS `onepulxyr` for the validated RF1/RF3 receiver route and matches original records for a single element or a bounded `aX90` array. Native paired `tancpxyr` matches original cases for constant on-carrier HX and Y contacts, TPPM, CW, inactive readout and a saved array. Native paired `hetcorlgcp2dxyr` matches original positive-delay, signed-offset and scalar captures. The saved `132` route uses RF3 for the first tilt, fixed FSLG waveform and reverse tilt. Hard H pulses and readout use RF2. Original bundles for this route also replay through eight controllers. Loopback checks complete samples in original receiver order even when DDR2 uploads first and during block-size updates. Operator abort retains only complete receiver pairs. A wrong receiver key stops acquisition and leaves no invalid archive. Cumulative DDR uplink credits count validated final, intermediate and zero FIDs. Credits advance at the common half-window for active receivers. A 70-FID run renews credit twice. A run aborted at the initial 64-transfer limit retains all 64 complete FIDs. | Extend the supported topology and FID layouts only after capturing the original startup and `nvrecvproc` behavior. Compare signal and parameter ordering against archives from both original receiver routes. Verify a paired loopback where the faster receiver reaches its limit while waiting for the slower receiver. Keep the verified paired layout limits until larger block-size and receiver order comparisons pass. Test malformed payloads at credit boundaries and delayed RTPS gaps. Compare the remaining paired HETCOR timing branches and optional waveform/receiver configurations. The multi-increment zero-start FSLG recipe is rejected before download, as the original fails to load its cached pattern. |
| Custom C PSG and experiment packs | The bounded runtime covers selected loops, conditional phases, timing, waveform and decoupling operations with differential fixtures. Original 400-MR records also cover forced real-time register writes after a delay, signed and clipped inputs, and the legacy hard and shaped pulse spellings. Custom `rcvrstepsize` and `rcvrphase` match the original phase register in explicit or implicit acquisition windows and across saved indirect arrays. Pbox `isarry` matches CURRENT array membership in the original compiler for empty, single, leading-group and inner-group spellings. Custom `123` RF3 hard pulses, fixed coarse and fine power, phase tables, blanking and gates match original active, inactive and two-element captures. Negative cases cover later array elements requesting `dm2`, unavailable routing, coarse and fine bounds, unclosed gates, and a saved relaxation pause omitted from the emitted sequence. Sequential RF3 shapes, signed carrier changes and fine phase match three original controller captures on the same site. The two-element saved array sets its phase step on the first FID and reuses it on the second. Native preflight rejects missing shapes, invalid carrier hops and unrestored carriers, and checks RF3 peak and heat using emitted waveform timing. Custom C `sim3shaped_pulse` matches original records for all-active triplets with named waveforms, three phase tables, equal and unequal widths, shared recovery and a saved array that changes longest channel. Preflight rejects occupied gates, invalid widths and excess RF3 heat. Explicit synchronous RF3 `dec2prgon` and `dec2prgoff` match the original WALTZ16 captures for active, idle, and saved array elements. The array changes state duration while reusing the original first-resolution pattern and preserves amplifier blanking between FIDs. Thermal preflight counts the emitted RF time and adds a conservative final waveform state. Implicit RF3 status C CW and WALTZ16 match original records for active, idle and inherited-unblanked FIDs on the same unpaired `123` route with one DDR. Preflight includes the complete emitted receiver window and rejects unsupported mode, route or occupied gates. Fixed-count `starthardloop` matches original three-channel controller records for single, triple and saved array counts. The repeated body admits hard RF1 and RF3 pulses and fixed delays, with table-based phase. The shape, gate and heat limits use every emitted repetition. The count can also be recomputed from the current transient and integer constants before the loop. Three original records cover one and eight scans and a saved array that changes the modulus at uniform `nt`. Positive counts and a per-scan definition are required. Later writes to the count, nested loops and repeated arithmetic are rejected. The test decodes the original RF1 and RF3 gate durations per repetition, and thermal preflight uses the minimum guaranteed cooling and maximum emitted heat. Custom `sim3pulse` matches the original hard pulse timing, phase and gates for equal widths, half-tick centering differences, short recovery, inactive transmitters and arrays. Shaped triplets recognize blank names as `hard.RF` and skip inactive lanes, including an all-inactive call. Thermal checking counts only the emitting lanes and uses minimum credited cooling and maximum RF heat for the optional final program state. One contiguous full-FID `startacq`/`acquire`/`endacq` on the unpaired three-transmitter route matches original controller records with idle, CW or WALTZ-16 RF3. Saved arrays verify distinct receiver delays, while short-delay cases exercise the original 50 ns minimum for the settle tail and RF3 shutdown synchronization. Saved States 2D runs match original controller ordering at every phase and d2, including repeated addition at a half-tick boundary. Rust archives the two acquisition axes and preserves completed FIDs when abort splits a phase pair. Synthetic simulator data processed by ft2d compare the complete original quadrature grid. Custom Solidspack dec2 DSEQ start and stop match complete original TPPM CW, shaped SPINAL and inactive captures through explicit receiver readout. Their native power words and pattern records remain on RF3, with guard and thermal checks evaluated before transfer. Unchanged Solidspack onepuldec2 C matches the original idle, RF3-only and dual-decoupling records on that route. The restricted first-element PSG command stream writes the same channel labels to the acquired archive and preserves protected record metadata. The unchanged Solidspack `tancpxdec2` C source matches original RF1 and RF2 constant or tangent-ramped HX contact, RF2 TPPM and RF3 CW or shaped SPINAL, and the acquired six channel labels. Shaped TPPM and SPINAL stop preset 1 on RF3 match fresh original controller and waveform records, including suppression of the redundant transmit-gate word during shaped SPINAL and the firmware idle gate at STOPEND. C static data persists across acquisition elements within one native compile. Original comparisons cover a running RF counter, saved d2 origin in States, and signed phase and short-string replacement in a grouped array. The unchanged Solidspack `decorcptan2d` C source matches four- and six-FID States outputs with RF1/RF3 constant or tangent YX contact and RF2 CW or programmed TPPM, plus simultaneous RF3 readout when selected. The typed PSG command stream preserves six channel labels and both indirect timing records, including the original assignment limits. Native stock `decorcptan2d` also publishes the timing records to CURRENT. | Compare shaped triplet odd-tick and short-padding variants and other simultaneous APIs, alternate status readout modes, additional explicit programmable shapes and concurrent RF events, nested RF3 loops and counts with conditional, table-derived or cross-scan inputs, 2D phase arrays, alternate routing and receiver topologies. Enumerate unsupported exported functions and compiler diagnostics from `psg`, `nvpsg`, and `kpsg`, then cover each against the original. Add representative fixtures from BioPack, BioSolidspack, Solidspack and imaging. Verify invalid RF, timing and receiver requests fail before download. Add custom RF3 multi-window and original Solidspack DSEQ cases, including shaped TPPM and the additional waveform modes and stop presets. Apply supported PSG label updates to the originating live CURRENT session as the legacy command handoff does, with an experiment-switch guard. Compare direct C string-global array hooks beyond the terminating null and other C extension storage outside the verified linear-memory path. |
| INOVA and Mercury pulse compilation | Supported INOVA s2pul, COSY and selected custom PSG programs compare original opcodes and parameter tables. The Mercury-VX analog profile covers both RF bands for s2pul and absolute-value COSY. First-generation Mercury detection requires consistent revision evidence for broker profiles. The offline first-generation s2pul compiler compares complete A-code, RF/AP setup, shims, fixed gain and autogain, idle VT, lock interlocks, PADLY, phase, noise and receiver words with original high- and low-band captures. The offline Acqproc harness checks native status, queue and abort framing. The isolated abort scenario verifies the original register and unregister handshake with fresh UDP listeners, busy status, a dropped datagram, truncated IDLE and a complete subsequent IDLE. | Port first-generation Mercury daemon scheduling, console transport, callback ordering, and FID uplink. Exercise failure and abort through fresh IDLE in a dedicated simulator. Port first-generation COSY, custom PSG, automated sampling and additional modes and profiles. Port additional sequence branches, calibrations and channel layouts for INOVA and Mercury-VX. Compare original A-code, real-time tables, receiver output and failed or aborted runs for each family. |
| Saved experiment commands | Native `rt`/`RT`, `rtp`/`RTP`, `rtv`, `svp` and `svf` exercise FID and parameter path selection, `nomenu`, indexed and whole-array `rtv` with `noabort`, retained acquired FIDs, archived snapshot semantics and restoration of acquired groups to CURRENT after 1D and 2D transforms. Direct `ft2d` and `wft2d` update resolved dimensions and reset baseline values after a successful transform, and `nopars` retains the recalled acquisition group. Tests cover malformed parameters, symlinks, changed files and preservation of acquired FID bytes and timing. Native `go` uses validated saved parameter snapshots. Direct `rtv` copies complete records into CURRENT and runs the available `fixpar` callback. A callback error leaves the copied records available and the calling macro continues. Native `rtx` preserves CURRENT records locked with `P_LOCK`, and the stock Solidspack `sample1` module matches the original selection and lock clearing. | Compare additional retrieval flags, whole-array destinations outside an active macro, archive notes edited during a session, stock console-specific `fixpar` actions and per-experiment workspaces. Keep Part 11 records and VFS restore separately verified. Compare the separate PROCESSED tree after 2D and higher-dimensional transforms, including copied processing groups and unweighted activation. Compare native processed-file writes against original file and parameter trees. |
| MAGICAL and native commands | Basic expressions, loops, macro arguments, and selected native commands have executable tests. The shipped `rtppar` runs unchanged with library precedence, returned root rank and path, `$##`, optional returns and both result and error paths. File, directory, macro and parameter-library lookup is covered. The shipped `iscppresat` and `iscpwet` use the native `getvalue`, `on`, and `strstr` behavior after data and parameter recall. Tests check distinct CURRENT and PROCESSED values, GLOBAL lookup, and missing optional returns. `fread` imports CURRENT records and independent USERTREE records, including new-only, reset, selected groups and value-only imports. An unchanged `getdim(path)` uses USERTREE and clears it when done. Local arrays support whole-array `rtv` and indexed access in the active macro. `setprotect` reads and updates CURRENT or USERTREE metadata, including the Solidspack lock-clearing idiom, P_PRO refusal after earlier changes and a whole-tree clear. Native `create`, `setgroup`, scalar and indexed `setvalue`, and `destroy` write CURRENT and USERTREE records. Whole CURRENT member deletion adjusts ordinary and grouped acquisition arrays and their saved dimension and cycle counts. The scoped `write` formatter prints or returns text and supports `%s`, `%d`, `%g`, and `%%`. Tests compare archives saved through `SVP` with original Vnmrbg. Native `setlimit`, `getlimit`, and `setenumeral` edit CURRENT or USERTREE metadata, including direct and indexed numeric limits, adding or clearing string enumerals, and flag validation. Tests compare original metadata records, save retained indexed limits, and preserve active phase values across metadata edits. Shipped `isreal` and `isstring` run unchanged through native file-mode block comments and `gettype`/SYSTEMGLOBAL `exists`. Native `settype` preserves saved metadata and the basic type while changing CURRENT and USERTREE subtypes. Native `groupcopy` copies complete records between CURRENT, PROCESSED, USERTREE and TEMPORARY, and supports GLOBAL and SYSTEMGLOBAL as sources. Original saved comparisons cover exact group selection, protected destination overwrite, arrays and enumerals, whole-tree replacement, and unchanged return variables. Native `paramcopy` compares the original rename and cross-tree behavior, full replacement of a protected record with an array and enumerals, and the success or missing-source return. A single-byte source is retained when copying into an ASCII tree. | Cover PROCESSED and other editing trees, explicit indirect array deletion and whole `array` deletion, multi-receiver dimension recalculation, and the remaining `write` format and destination options. Extend protection handling to remaining trees and compare original `list` traversal order, `alist` and quoted local-array name lists. Extend `fread` and `rtx` to the remaining trees and account for GLOBAL operator state and console status updates. Compare dynamic local names and sparse array assignment. Inventory commands registered in `src/vnmr/table.c` and evaluate the common and experiment-pack macros. Compare parameter trees and arrays, broader `exists` types, control flow, formatting, error and return behavior against Vnmrbg. Verify legacy administrator-profile import, installed application libraries and `curexp` from a standalone app. Include archived-data sessions where macros chain recall, processing and saving. Compare quoted local-array name lists and remaining tree edits for `settype`. Compare GLOBAL and SYSTEMGLOBAL destination edits and legacy TEMPORARY lifetime. Self-copy returns an error in both forms to preserve existing records. Compare intentionally mixed non-ASCII archive encodings and both global write destinations. |
| Scientific processing and data | Fourier, selected weighting and baseline correction, paired 2D processing, F1 linear prediction, quadrupolar transforms and J-resolved display have reference tests. `dconi` reapplies explicit frequency-axis selectors, reference offsets and scaling to the existing contour grid. Tests compare display coordinates and the unchanged full complex grid. `wft2d` and `wft2da` combine four acquired FIDs per increment with the original 16 coefficients and sign conventions. Both receiver selections and the shipped `gHMBCmeAD_process` have full-grid numerical references. Transform completion preserves the CURRENT and PROCESSED distinction for display, acquisition and processing records, including `nopars` behavior. The dense `ft3d` command matches original intermediate F3 and F2, final full F1 and reduced volume data for synthetic States and weighted coefficient tables, both phase array orders, 16- and 32-bit raw samples, block CT and scale, zero fill, and negative-type signs. Saved apodization applies exponential, Gaussian and shifted sine windows and first-point scaling at the corresponding F3, F2 or F1 FFT. Both phase orders match original values at every stage. Saved and live phase-sensitive F3, F1 and F2 zero- and first-order angles match original phase and header ordering. Dense `ft3d` supports the time-domain tail-mean and spectral edge-ramp DC operations, including mixed active axes and a larger direct Fourier size. Live flags, Fourier size and the unwrapped direct phase survive into the processed sidecar. The command writes a native VNMR `data1` with related header fields and protects an existing file from replacement. Native `getplane` extracts all 80 orthogonal planes and three projections byte for byte from the original single-file reduced fixture. It consumes the processed parameter sidecar and can run immediately after desktop `ft3d`. Reduced planes and projections can be reopened at `path3d` using `dplane`, `dproj`, `select`, `nextpl`, and `prevpl`. Display uses the physical axes, respects first- and second-decoupler selectors, loads acquisition and processing records into CURRENT and PROCESSED, and preserves CURRENT edits when stepping between planes. The desktop keeps complete raw records with the live PROCESSED view. 2D processing restores its acquisition group after copying CURRENT processing records and uses live PROCESSED sweep values for axes and weighting. `svf` saves the live acquisition metadata and the original FID bytes. | Port external 3D weight files, time-domain sampling windows, acquired-block phase and DC corrections, alternate display modes, baseline, LP, truncated axes, partial-volume and nonuniform processing, standard coefficient fallbacks, full-volume reopening, remaining 3D selection and display options, adding a new family to an existing extraction directory, and full-complex or multi-file extraction. Compare remaining `procpar3d` records and processing sidecars against legacy example sessions. The legacy real Fourier size of 16 uses the wrong number of FFT stages; native dense processing currently requires 32 or more. Port solvent-subtraction filters, partial four-trace processing, remaining quadrature modes and native 2D processed-file writing, spline baseline, peak and integral operations, DSP, default and custom axis units, and imaging paths. Check complete numerical grids, binary headers, phase, axes, scaling, and reopening written data in both applications. Compare the remaining original 3D exceptional field-by-field metadata updates and preservation of extra array elements. |
| Instrument controls and automation | INOVA and DDS lock/spin/VT operations and DDS manual liquid sample changes have loopback coverage. The disconnected DDS diagnostic reports discovery failure and endpoint counts. Native workstation checks inspect the current draft, record the installed console label and revision evidence, read the site and global parameters, validate local DDS binding, and save a log. They keep the saved console report and its controls separate. A CLI can run the same setup check before a console is attached. | Implement accessory-specific operations and automated sample handling. Compare request and status ordering, interlock rejection, stale or mismatched readback and timeout in simulators. DDS XPARSER status is a readback of the requested state. The monitor counter also advances on `GETSTATBLOCK`. |
| Hand-off and installation | The desktop runs without Java by default. A portable packaging tool installs the stock sample, starter libraries, compiler distribution and license notices next to the executable. Relocated arm64 macOS and x86-64 Ubuntu 26.04 packages find the bundled data and starter libraries and compile the saved shaped INOVA experiment offline with the bundled Zig compiler. Supported simulator workflows use site parameters and original firmware protocols. Relocated Apple silicon macOS and Ubuntu 24.04 x86-64 previews from `0a62cb1e` load the packaged 16,384-point FID and compile the six-FID RF3 States experiment with the bundled Zig executable. The macOS signature and Linux archive and dynamic dependencies passed their checks. | Verify clean macOS and Ubuntu GUI launch, portable starter-library lookup and file dialog operation. Build on the oldest supported Linux baseline and verify dynamic dependencies there. Compare legacy workflows for acquisition setup, regulated users, database-backed experiment browsing, plotting and the broader experiment packs. |

## Test gates

For every major milestone, compare with the original source and capture the
observable differences in targeted tests. Review legacy behavior and
regressions independently. Use a WebAssembly-capable Zig or Clang compiler
with `RUSTNMRJ_PSG_CC` for C PSG coverage. Leave `RUSTNMRJ_DDS_CASE` unset for
the full loopback acquisition matrix. For full 2D grid comparisons, point
`RUSTNMRJ_REFERENCE_2D` to the original grids expected by `src/two_d.rs`.

```sh
cargo test --locked --offline --all-targets --all-features
cargo fmt --all -- --check
cargo clippy --locked --offline --all-targets --all-features
```

Record any scoped runs, tool or fixture prerequisites, and lints reported by
the toolchain. A scoped simulator matrix or locally supplied reference grid
has the scope of its recorded configuration.

## Independent review follow-ups

| Review item | Evidence required |
| --- | --- |
| TCP warning uploads | Upload warnings can continue beyond the diagnostic budget. Verified with 1,030 successful warning-bearing FIDs, replay rejection on hard stop and truncated input with warnings included, and a split fault after a final-FID warning burst. Actual abort and stop acknowledgement retain their firmware deadlines. Legacy WERR/WEXP/WSU routing and broader replay end-status cases remain in the TCP and MAGICAL rows. |
| DDS effective console profile | The effective console ID guards unsupported iCAT external triggering and ID-less bundle replay. Custom C sees the live ID for compilation without adding it to the archive. Original controller records compare the 30 and 40 ns plain custom delays for VARDDS and both iCAT profiles. Lowercase aliases and compiler auto-discovery are exercised. Compare remaining short-delay branches in stock 2D and solids sequences, including COSY, gCOSY, EXSY and twopul, and short delays inside hardware loops and ADC or offset tails. |
| Legacy sample handling | Signed sample location and the detection bit are available through legacy readhw loc. The legacy eject read returns zero. Sample commands require one active numeric traymax=0 before submitting any write. Duplicate, absent, string and autosampler settings are rejected. The DDS simulator verifies interim polling during the full ten-second seating, nowait submission and no retry on confirmation timeout. Automated gripper/robot workflows and physical qualification remain open. |
| DDS lock calibration | Confirmed lockpower, lockgain, lockphase and z0 pass through hardware readback, the App worker and the DDS experiment created by go. DDS rejects 64 dB before XPARSER. The reviewed INOVA firmware accepts 68 dB and the TCP simulator rejects 69 dB before sending a write. The original DDS startup capture compares all four calibration words. |
| Mercury high/low-band metadata | Original Mercury-VX code, RT parameters and tables match with alternate or absent rfband labels on the verified high/low and low/high routes. Frequency and power limits still guard the corresponding analog board. Native compilation and original-bundle replay retain saved dp while using four-byte integer FIDs. Dedicated high/high standby synthesis and a Mercury mode for raw capture replay remain open. |
| Attribution and scope | Complete the changed-file notices and align the component ledger with verified DD2 sequence and custom C coverage. |

## Verification history

- TCP uplink warnings and archive recovery. The locked macOS suite passed all
  112 tests with the C PSG compiler enabled, including the 920-case DDS
  simulator matrix. Ubuntu passed 21 TCP tests,
  seven processing tests with original 2D reference grids, and three MAGICAL
  tests. The macOS format check passed. The locked macOS Clippy check completed
  with the same 36 warnings as the starting tree, including 27 duplicates.
- Stock COSY preparation. The locked Ubuntu all-target, all-feature build
  passed all 114 tests in a network-isolated simulator container, including
  932 DDS scenarios, original 2D reference grids and the C PSG compiler.
  Twelve targeted completion and abort runs matched six original NVPSG fixtures. The macOS format check and both RF
  preflight tests passed. The locked macOS Clippy check reported the same 36
  warnings as the preceding checkpoint, including 27 duplicates.
- Saved experiment recall and native input snapshots. The locked macOS
  all-target, all-feature build passed 116 tests with Zig, including 932 DDS
  simulator cases. Separate completion and acknowledged-abort tests replaced
  the on-disk procpar during the run and confirmed that the archive retained
  the snapshot used to compile it. Format and locked Clippy checks passed.
  Clippy reported the existing 36 warnings, including 27 duplicates.
- Appdirs and MAGICAL command compatibility. The locked macOS all-target,
  all-feature build passed 119 tests with Zig and 932 DDS simulator cases.
  Targeted checks followed the shipped `rtppar` macro, ranked application
  directories, and verified argument and error reporting against legacy
  source. Format passed and locked Clippy reported the existing 36 warnings.
- TCP CASE notices and acknowledged abort. The locked macOS all-target,
  all-feature build passed 120 tests with Zig and 932 DDS simulator cases.
  Twenty-two targeted TCP tests verified warning continuation, hard-stop
  ordering, retained FIDs and the required firmware abort acknowledgement.
  The full run included original 2D numerical grids, and format and locked
  Clippy passed with the existing 36 warnings.
- Three-transmitter 400-MR startup and `trapdorycpx`. The locked macOS
  all-target, all-feature build passed all 127 tests with Zig and original
  2D reference grids. Eight isolated shards covered all 942 DDS scenarios.
  Five original NVPSG captures matched controller records, including RF3
  fine-power changes and CW, TPPM, SPINAL and decoupling off. The targeted
  simulator checks covered FID completion, acknowledged abort and unexpected
  transmitter discovery. Format and locked Clippy passed with the existing
  36 warnings, including 27 duplicates.
- Saved 2D CURRENT synchronization. The locked macOS all-target,
  all-feature build passed all 128 tests with Zig and original numerical
  reference grids, including 942 DDS scenarios across isolated shards.
  The recalled MQMAS example matched all 1,024 quadrature points at
  `1.439e-7` relative RMS error. Targeted command tests verified preserved
  inactive settings, exact saved FID bytes and retention of prior display
  state on an invalid transform. Format and locked Clippy passed, with the
  existing 36 warnings.
- Independent RF2 and RF3 decoupling. Six original NVPSG captures matched
  all seven controller streams for `onepuldec2`, `tancpxdec2` and both
  States components of `decorcptan2d`. Twelve scoped simulator cases passed
  for completion and acknowledged abort. The locked macOS all-target,
  all-feature test build passed all 131 tests with Zig and original
  numerical reference grids, including 954 isolated DDS scenarios.
  Format and locked Clippy passed with the existing 36 warnings.

- VNMR frequency axes and `dconi`. The locked macOS all-target,
  all-feature gate passed 133 tests with Zig, including 954 DDS simulator
  cases. Targeted checks verified ppm, Hz, frequency and reference handling
  against original display formulas and reprojected the recalled contour
  without changing the MQMAS numerical grid. Invalid display parameters
  preserved the previous contour. Format and locked Clippy passed, with
  the existing 36 warnings.

- Forced real-time initialization in custom C PSG. The locked macOS
  all-target, all-feature gate passed 134 tests with Zig, including 956
  DDS simulator scenarios. The original reference matched all controller
  streams with post-delay forced writes, signed and clipped register
  values, and the legacy hard and shaped pulse spellings. Targeted
  loopback runs covered completion and acknowledged abort. Format and
  locked Clippy passed with the existing 36 warnings.

- Bundled dual-DDR replay. The locked macOS all-target, all-feature gate
  passed 135 tests with Zig and original numerical grids, including 960
  DDS simulator cases. Four focused scenarios covered physical board
  order, block-size updates, preserving the first complete pair on abort,
  and a mismatched receiver key. The archive unit test delivered DDR2
  first and preserved the original interleaving. Format and locked Clippy
  passed with the existing 36 warnings.

- Relocatable desktop packaging. Clean macOS arm64 and Ubuntu 26.04 x86-64
  relocations found the bundled sample and starter libraries, loaded the
  16,384-point `s2pul` example, and compiled the shaped INOVA fixture
  offline using the bundled Zig distribution. The relocated macOS bundle
  passed strict code-signature verification. The incomplete-Zig check
  rejected a distribution without its standard library. The locked macOS
  all-target, all-feature suite passed 136 tests including 960 DDS
  simulator cases. Format and locked Clippy passed with the existing
  36 warnings.

- Three-transmitter `dcptan`. Five original NVPSG captures matched all
  seven controllers for on-carrier constant HY and YX contacts with TPPM,
  SPINAL, CW, decoupling off, and zero RF1 fine power. Ten simulator
  completion and acknowledged-abort scenarios passed on the saved settings.
- Custom PSG Pbox `isarry`. Four captures match the original token-boundary
  behavior for empty, single, leading-group and inner-group array spellings.
  The combined locked macOS all-target, all-feature gate passed 140 tests
  with Zig and the original 2D grids, including 970 DDS simulator cases.
  Format and locked Clippy passed with the existing 36 warnings.

- Native paired `onepulxyr`. Four original NVPSG captures matched the
  eight controller streams for scalar and arrayed RF1 power, the zero-X
  and RF2-off path, and asymmetric receiver gain and timing. DDS loopback
  exercised normal completion and abort while preserving complete receiver
  pairs. The TCP simulator accepts properly ordered A-code buffers that were
  already in flight when a fragmented firmware stop notice arrived. The
  locked macOS all-target, all-feature gate passed 143 tests with Zig and
  original 2D grids, including 977 DDS simulator cases. Format and locked
  Clippy passed with the existing 36 warnings.

- Stock three-transmitter REDOR1, REDOR2 and X/Y INEPT. Ten original
  REDOR captures and five INEPT captures matched controller records,
  including RF3 toggles, zero trains, unequal refocusing widths, constant
  contacts and REDOR2 timing sweeps. The integrated simulator covered
  26 new completion and abort scenarios. The locked macOS all-target,
  all-feature gate passed 147 tests with Zig and the original 2D grids,
  including 1003 DDS simulator cases. Format and locked Clippy passed
  with the existing 36 warnings.

- Four-trace phase-sensitive processing and VNMR parameter trees. Seven
  Vnmrbg comparisons passed over all 1,024 quadrature points with a maximum
  relative RMS error of 1.319e-7. They include both receiver selections,
  default and explicit signs, inactive saved coefficients, and the unchanged
  `gHMBCmeAD_process` selector. The command tests ran the original
  `iscppresat` and `iscpwet` macros with separate CURRENT and PROCESSED
  trees. Subtraction filter requests reject before replacing the prior 2D
  grid. The locked macOS all-target, all-feature gate passed 150 tests with
  Zig and the original 2D grids, including 1003 DDS simulator scenarios.
  Format and locked Clippy passed with the existing 36 warnings.

- Paired `tancpxyr`, J-MAS, custom receiver phase and frequency-selective
  REDOR. Four paired, two J-MAS, two custom C and seven `fsredor` captures
  matched the original controller records. The `fsredor` checks include
  mismatched RF1 and RF3 widths and quantized offsets. The preflight rejects
  low relaxation delay and an RF3 thermal limit breach. The locked macOS
  all-target, all-feature suite passed 157 tests, including 1,033 DDS cases
  and the original 2D numerical grids. Formatting passed. Clippy reported
  the same 36 existing warnings, including 27 duplicates.

- TCP terminal and DDS upload flow control. Twenty-nine focused TCP tests
  covered split warnings, matching delayed terminal cleanup, truncated
  status and two stops followed by one ready during both hardware preflight
  and readback. Focused DDS cases renewed credits for 70 COSY FIDs, retained
  64 complete FIDs after an abort at the firmware window, processed
  intermediate updates from multiple trace groups and retained complete
  receiver pairs. The locked macOS all-target, all-feature suite passed 165
  tests, including 1,034 DDS scenarios and the original 2D grids. Formatting
  passed. Clippy reported 35 existing warnings, including 27 duplicates.
  The same ordered sources passed the 29 TCP tests, four focused DDS
  scenarios and the original four-trace 2D grids on Ubuntu 24.04 in a
  network-disabled container. The Ubuntu development build opened
  `fid1d.fid` and launched under Xvfb.

- 400-MR 3D RAD and SPC5 and paired HETCOR. Nine original volume programs
  and four original paired HETCOR programs matched all controller records
  and waveform payloads. Targeted volume runs preserved complete FIDs on
  abort. All eight paired HETCOR completion and abort runs passed, including
  both receiver selections on the acquired 2D data. Preflight catches the
  cached zero-start waveform, late-volume duty violations, and RF3 heat.
  The locked macOS all-target, all-feature suite passed 170 tests, including
  1,060 DDS simulator scenarios and the original numerical grids. Format
  and locked Clippy checks passed with 35 existing warnings, including 27
  duplicates.

- Native VNMR parameter imports and protection. Original Vnmrbg cases matched
  stock Solidspack template lock selection, signed masks, whole-tree clearing
  and preserving earlier updates on a protected parameter. CURRENT and
  USERTREE remained independent. Tests covered whole saved arrays, quoted
  indexes, unreadable archive candidates, metadata-only edits with inactive
  Fourier counts, and an unchanged stock getdim macro. The locked macOS
  all-target, all-feature suite passed 176 tests, including 1,060 DDS simulator
  scenarios and the original numerical grids. Format and locked Clippy passed
  with 35 existing warnings, including 27 duplicates.

- Three-transmitter Pbox on the 400-MR VARDDS `123` single-receiver site.
  Three original Pbox captures matched controller records, including
  different longer pulses, signed RF3 offsets and a saved offset array.
  The RF3 amplitude, coarse attenuation and thermal preflight rejection
  cases passed. Six three-transmitter completion and abort cases passed,
  along with the existing two-transmitter completion and abort cases.
  The locked macOS all-target, all-feature suite passed 178 tests,
  including 1,066 DDS simulator scenarios and the original numerical grids.
  Format and locked Clippy passed with 35 existing warnings,
  including 27 duplicates.

- Dense 3D Fourier processing. Original Vnmrbg generated matching coefficient
  tables in both phase orders. Original Linux FT3D comparisons covered the
  full F3, F2 and F1 grids, two reduced volumes and 16-bit raw FIDs. The
  largest relative RMS difference was 1.769e-7. Controlled checks rejected
  truncated or unsupported axes and oversized coefficient weights. The
  native desktop command wrote the standard reduced data file and
  preserved a prior output and the acquired archive. The locked macOS
  all-target, all-feature suite passed 184 tests, including 1,066 DDS
  simulator scenarios. Format and locked Clippy passed with 35 existing
  warnings, including 27 duplicates.

- Custom RF3 on the single-receiver 400-MR VARDDS 123 route. Active,
  inactive and two-FID saved-width cases matched all original controller
  records byte for byte. The three completion and three abort runs passed,
  and the two-FID abort retained the first completed FID. The preflight
  cases covered routing, an active dm2 flag in a later element, coarse
  and fine power, an unclosed RF gate, and heat when a saved d1 was omitted
  from the emitted sequence. The locked macOS all-target, all-feature suite
  passed 186 tests and 1,072 DDS simulator scenarios. Format and locked
  Clippy passed with 34 pre-existing warnings, including 26 duplicates.

- Desktop `ft3d('fg', path)` followed by `getplane('xall')` builds a processed
  sidecar and extracts orthogonal planes. All 80 original reduced plane files and
  all three signed skyline projections matched byte for byte. Tests cover
  separate extraction and volume paths, stale volume sources after `rt`,
  sidecar/Fourier-header disagreement, and rejection of special files. The
  locked macOS all-target/all-feature build passed 188 tests, including 1,072 DDS
  simulator scenarios. Formatting and Clippy passed with existing warnings.
  The dense Fourier checkpoint also passed all five `three_d::` tests and the
  desktop `ft3d` command on Ubuntu 24.04 x86-64, with a largest measured relative
  RMS difference of `1.7687e-7`. Physical-console qualification remains pending.

- Sequential three-channel custom C PSG adds `dec2shaped_pulse`,
  `dec2offset`, `dec2stepsize` and `dcplr2phase` for the
  VARDDS `123` site with one DDR receiver. Entire controller records
  matched three original NVPSG captures, including positive and negative
  carrier changes and a two-FID array whose phase step is set only once.
  Six local DDS runs checked completion and confirmed abort. Abort on the
  two-FID array preserved the first complete FID. Offline rejection covers
  absent waveforms, loss of the saved carrier, and out-of-range offsets.
  The locked macOS all-target/all-feature build passed 190 tests and
  1,078 DDS scenarios, formatting and Clippy with existing warnings.
  Physical-console qualification remains pending.

- The native desktop opens saved single-file reduced 3D slices and
  projections with `dplane`, `dproj`, `select`, `nextpl`, and `prevpl`.
  Against the original extraction, tests compare signed samples, switched
  axis orientation, explicit ppm selectors, and CURRENT/PROCESSED records.
  Changing `trace` and running `dconi` redraws the same plane. Navigation
  preserves reference edits. Invalid indices and unsupported projection
  arguments preserve the selected data. The locked macOS all-target/all-feature
  build passed 191 tests and 1,078 DDS simulator cases. Formatting and Clippy
  completed with warnings. The focused desktop selection test also passed on
  Ubuntu 24.04 x86-64. Physical-console qualification remains pending.

- Custom C `sim3shaped_pulse` compiles three active named waveforms on
  the VARDDS `123` site with one DDR receiver. Equal-width, RF2-longest
  and two-FID changing-longest cases matched all original controller
  records, including shared recovery, waveform samples and phase tables.
  Preflight rejects occupied gates, zero width and excess RF3 heat. All
  six targeted local DDS captures completed or acknowledged abort as
  requested. The partial array retained its single complete FID.
  The locked macOS all-target/all-feature suite passed 193 tests and
  1,084 DDS scenarios. Formatting passed. Clippy completed with warnings,
  including the C host-call argument count. Physical qualification is pending.

- Native `create`, `setgroup`, `setvalue` and `destroy` edit CURRENT
  and USERTREE records. The saved archive checks compare original VNMR
  subtype, group, limit, protection, and array values. Whole deletion of
  ordinary and jointly arrayed CURRENT members recalculates the three saved
  acquisition-dimension records and preserves the original archive layout.
  Original Vnmrbg and Rust returned the same formatted `write('line3',...)`
  text and matched the saved grouped-array values with implicit `ni` and
  `ni2`. Native edits reject ambiguous duplicate records and text that
  would lose a backslash when read by legacy VNMR. The locked macOS
  all-target/all-feature suite passed 195 tests and 1,084 DDS scenarios.
  Formatting and Clippy completed with warnings. Explicit indirect and
  multi-receiver array operations still need original comparisons.

- Native `setlimit` and `getlimit` preserve direct and indexed limits.
  `setenumeral` replaces, appends without duplication, or clears string
  enumerals and honors the original protection bit and flag length.
  Native saved records match Vnmrbg. Additional cases preserve a live
  phase while editing its limits, verify USERTREE isolation, round-trip an
  indexed limit through `SVP`, and read direct limits with no usable system
  table. The locked macOS all-target/all-feature suite passed 196 tests
  and 1,084 DDS simulator scenarios. Formatting and Clippy completed with
  warnings. The separate arm64 macOS and Ubuntu 24.04 x86-64 preview
  packages built from `7205574` found the bundled 16,384-point example FID
  and compiled the saved two-FID RF3 experiment with bundled Zig offline.

- Explicit `dec2prgon` and `dec2prgoff` compile synchronous RF3
  WALTZ-16 on the validated VARDDS `123` route. Active, idle and
  two-element saved arrays match complete original NVPSG controller
  records. The array changes recovery timing while reusing the cached
  pattern and inherits the amplifier state until its explicit final
  blank. Preflight checks idle RF, the saved carrier, terminal stop, and
  the emitted program window plus one waveform state for the heat
  limit. Targeted local DDS completed or aborted all captured recipes
  and retained one complete FID on array abort. The locked macOS
  all-target/all-feature tests passed 198 tests and 1,090 DDS scenarios.
  Formatting and Clippy completed with warnings. Physical-console
  qualification and further combinations remain pending.

- Dense `ft3d` applies saved exponential, Gaussian and shifted sine
  windows and first-point scaling before each corresponding transform.
  Nine original F3, F2 and F1 stage grids cover both phase array orders,
  weighted coefficients, and extreme negative line broadening and narrow
  Gaussian windows. Relative RMS differences were at most `2.2577e-7`
  over 65,536 values per grid. The desktop test saves and reopens the
  processed parameters, then changes live `lb` and verifies both the
  transform and the sidecar. Assigning then disabling line broadening
  preserves the new value without weighting, while reversing the order
  reactivates the window. Independent review checked both orderings and
  the extreme-window and CURRENT override fixes. The locked macOS
  all-target/all-feature gate passed 200 tests and 1,090 local DDS
  scenarios. Formatting passed. Clippy completed with warnings.
  Physical-console qualification remains pending.

- Custom C PSG applies implicit RF3 status C CW or WALTZ-16 on the
  validated unpaired VARDDS `123` route with one DDR receiver. Four
  original controller sets match byte for byte, including active and
  idle array entries and inherited unblanked readout at both STOPEND
  and final RF3 cleanup. Preflight includes the full emitted receiver
  window in RF heat and rejects unsupported modes and occupied gates.
  Local completion and confirmed abort preserve the expected number
  of FIDs, including one complete FID after aborting the two-element
  inherited-blanking fixture. The locked macOS all-target/all-feature
  gate passed 202 tests and 1,098 local DDS scenarios. Formatting
  passed and Clippy completed with warnings. Physical-console
  qualification remains pending.

- Dense phase-sensitive `ft3d` applies saved zero- and first-order
  phase and time- and frequency-domain DC correction on the original
  dimensions. Fifteen stage grids match original VNMR across States and
  arbitrary coefficients, both indirect orders, mixed DC flags, and a
  larger direct Fourier size. Relative RMS differences are below
  `2.9e-7` on macOS and Ubuntu 24.04 x86-64. Archive checks preserve the
  full phase header, a live `rp=270` and the DC flags and Fourier sizes
  in the processed sidecar. `getplane` and `dplane` reopen the result.
  All nine focused processing tests and three desktop commands passed
  in network-disabled Ubuntu. The locked macOS all-target/all-feature
  gate passed 206 tests and 1,098 local DDS scenarios. Formatting
  passed and Clippy completed with warnings. Acquired-block phase and
  DC corrections and additional display modes remain tracked above.

- Fixed-count custom RF3 `starthardloop` supports bounded, nonnested
  loops with hard pulses and fixed delays on the VARDDS `123` one-DDR
  configuration. The first scan initializes each nonconstant count
  without permitting subsequent writes to it. The body accepts
  table-based pulse phase and rejects repeated real-time arithmetic.
  Single, triple and saved three/seven-count arrays matched all
  original controller records. The second array FID exceeded the
  configured thermal limit in a negative test and was rejected before
  download. Six local DDS runs completed or confirmed abort, including
  retention of one complete FID on the aborted two-element array. The
  locked macOS all-target/all-feature gate passed 208 tests and 1,104
  local DDS scenarios. Formatting passed and Clippy completed with
  warnings. Physical-console qualification remains pending.

- `sim3pulse` and `sim3shaped_pulse` match twelve complete original
  NVPSG controller sets on the unpaired VARDDS `123` one-receiver site.
  Hard pulse cases cover equal widths, odd centering, short padding,
  explicit 25 ns recovery, inactive lanes, and array changes. An
  active blank shaped name loads `hard.RF`, while inactive lanes load
  no waveform or pulse-phase table. The validated array and no-op
  cases match original activity and timing. RF preflight checks the
  active lanes and bounds heat carry using the minimum cooling and
  maximum RF contribution for an optional final waveform state.
  The locked macOS all-target/all-feature gate passed 212 tests and
  1,128 local DDS cases, including 24 new completion and abort scenarios.
  Formatting passed and Clippy completed with warnings. Odd-tick shaped
  waveforms and physical-console qualification remain pending.

- First-generation Mercury setup detection distinguishes Acqproc from
  compatible Mercury-VX profiles and treats contradictory or stale evidence
  as unconfirmed. Two original offline Linux `s2pul` captures verify the
  old low-core and automation preface, host queue bytes and selected pulse,
  delay and receiver timer words. Independent comparison corrected the
  two ordered FIFO-overhead subtractions at a long-delay rounding boundary
  and checked inactive block and steady-state scans and automation limits.
  The in-process Acqproc tests verify the native 288-byte status layout,
  truncation rejection and distinct queue and abort framing. The macOS
  locked all-target/all-feature gate passed 218 tests and 1,128 local DDS
  scenarios. Formatting passed and Clippy completed with warnings. The
  full first-generation compiler, daemon state machine and FID transfer
  remain software gaps. The test harness contacts no installed daemon.

- Custom 400-MR RF3 hard-loop counts can depend on `ct` through validated
  scan-local arithmetic. Two modulus values and a saved array match three
  complete original controller sets. The array uses one `nt` setting,
  as required by the startup and archive paths. Independent review checked
  the defining register writes, rejected later mutation, decoded emitted
  repetition and RF gate durations, and checked that shorter windows cannot
  conceal heat carried into the next FID. Six new DDS cases verify
  completion and confirmed abort, including retention of the completed
  FID after an array abort. The locked macOS all-target/all-feature gate
  passed 220 tests and 1,134 DDS scenarios. Formatting passed and Clippy
  completed with warnings. More general arithmetic, conditionals, nested
  hardware loops and physical-console qualification remain pending.

- The console setup check reports the selected draft profile, conflicting
  console evidence, missing and malformed site files, and whether the
  local DDS address can be bound. The same report is persisted under the
  RustNMRJ log directory. The file reader checks size, file type and
  permissions, and the application keeps setup and live console results
  independent. The local check sends no packets. Ubuntu 24.04 x86-64 built
  with locked dependencies and verified the command-line report and the
  saved log with a synthetic 400-MR site. The locked macOS
  all-target/all-feature gate passed 223 tests and 1,134 DDS scenarios.
  Formatting passed and Clippy completed with warnings. Console
  provisioning and physical qualification remain separate.

- Native `gettype` and `settype` reproduce VNMR parameter subtypes and
  preserve values, limits, groups and protection when saving changes.
  Original offline Vnmrbg comparisons cover implicit tree order, undefined
  queries, and the unchanged stock `isreal` and `isstring` macros on
  CURRENT and SYSTEMGLOBAL. The desktop packages include both shipped macros. Native tests also check that a subtype list
  retains its applied prefix when a later parameter has an incompatible
  basic type. The locked macOS all-target/all-feature gate passed 224 tests
  and 1,134 DDS scenarios. Formatting passed and Clippy completed with
  warnings. Quoted local-array name lists and additional editable trees
  remain pending.

- The read-only first-generation Mercury inspection command uses the native
  `s2pul` compiler on a fresh saved experiment. Seven complete original
  code and queue comparisons cover H1 and C13, calibrated coarse and fine
  RF power, two filter regions, pulse and sample timing, fixed gain and
  autogain, hard and warning lock interlocks, an inactive saved PADLY
  and a delay shorter than one hardware tick, and signed shim words.
  Independent review found the original inactive PADLY behavior, active
  coil selection, and pulse subtype conversion. Regression checks reject
  unqualified duty, point counts, active temperature control, automation and site
  power limits before any handoff. Ubuntu 24.04 x86-64 built and ran the
  offline inspection CLI for three original inputs. The macOS locked
  all-target/all-feature gate passed 227 tests and 1,134 local DDS
  scenarios. A DDS delivery acknowledgement timed out on the first run of
  one shard. All 141 cases for that shard passed with the same pinned
  binary on a fresh loopback domain. Formatting passed and Clippy
  completed with warnings. The
  inspector emits a report only. The older acquisition daemon, transfer,
  and physical qualification remain open.

- On the unpaired 400-MR `123` route, custom C `startacq`, `acquire`
  and `endacq` collect one complete contiguous FID. Six complete
  original controller sets cover RF3 idle, CW and WALTZ-16, a saved
  receiver delay array, and the original 50 ns acquisition settle-tail
  cutoff. Independent review and captures verify the RF3 gate, WALTZ-16
  STOPEND, and precise DDR receiver timing on both sides of the cutoff.
  Native preflight rejects invalid count and dwell, broken receiver
  windows, active RF1 at acquisition, and excess RF3 heat. All twelve
  focused simulator cases passed including confirmed abort and one
  retained complete FID after array abort. The locked macOS
  all-target/all-feature gate passed 229 tests and 1,146 DDS scenarios.
  Formatting passed and Clippy completed with warnings. Additional
  explicit receiver routes and physical qualification remain pending.

- Custom RF3 States 2D receiver windows match three complete original
  controller sets, including unequal saved d2 increments and a half-tick
  timing boundary. The native compiler uses the original repeated d2
  addition and phase 1 then phase 2 per increment. The archive retains
  the scalar saved d2, sweep, phase list and both acquisition axes. Six
  focused DDS cases verify complete acquisition and confirmed abort.
  The partial-array case preserves the first three FIDs, and processing
  rejects the incomplete acquisition. Native ft2d reconstructs all
  16,384 quadrature points from synthetic simulator data with relative
  RMS error 8.155e-8 against original offline Vnmrbg. Independent
  review checked the original receiver phases, STOPEND and delay
  records. The locked macOS all-target/all-feature gate passed 230
  tests and 1,152 loopback DDS scenarios. Formatting passed and
  Clippy completed with warnings. Physical qualification remains open.

- Custom C Solidspack DSEQ can route dec2 through RF3 for one full
  explicit receiver window. The idle, TPPM CW and shaped SPINAL cases
  match complete original controller records. Independent review
  confirmed coarse and fine power, the SPINAL state duration, the
  complete receiver-window STOPEND, and final transmitter shutdown.
  The preflight rejects out-of-range amplitude, an unclosed program
  and excess RF3 heat. Six focused loopback runs passed. All aborts
  received the firmware-style acknowledgement before a FID was
  published. The locked macOS all-target/all-feature gate passed
  232 tests and 1,158 DDS scenarios. Formatting passed and Clippy
  completed with warnings. Shaped TPPM, additional stop presets and
  other DSEQ modes still need their own comparisons.

- The unchanged Solidspack `onepuldec2` C source compiles as custom PSG
  from saved parameters on the 400-MR VARDDS `123` one-DDR profile. Three
  original NVPSG captures match the complete controller and waveform records
  with idle, RF3-only and simultaneous RF2/RF3 readout. This includes coarse
  and fine power, RF blanking and shutoff, phase, receiver timing, and FID
  configuration. The acquisition archive copies the four actual channel
  labels and retains their saved record metadata and unrelated parameters.
  An isolated original Vnmrbg group-copy replay verifies the labels.
  Unsupported PSG commands and invalid protected assignments fail before
  download. The independent review scoped live CURRENT updates separately.
  Six loopback runs cover normal and aborted acquisition. The locked macOS
  all-target/all-feature gate passed 234 tests and 1,164 DDS simulator
  scenarios. Formatting passed and Clippy completed with warnings.
  Physical-console qualification remains pending.

- The unchanged Solidspack `tancpxdec2` source compiles directly from
  saved parameters through custom C PSG on the 400-MR `123` one-DDR
  profile. All original controller and waveform records match for constant
  HX with RF3 CW or SPINAL and for a genuine 240-microsecond tangent ramp.
  Independent review checked the 16-tick ramp states, peak RF2 fine code
  `0x1c0084d7`, fixed RF1 level, and both 819,920-tick readout shutdowns.
  Three completion cases verify FIDs, preserved contact parameters and six
  archived channel labels. Three operator aborts require acknowledgement
  before any FID is published. The locked macOS all-target/all-feature gate
  passed 235 tests and 1,170 DDS simulator scenarios. Formatting passed.
  Clippy completed with warnings. Physical-console qualification remains
  pending. RF3 contact, other YX ramps and additional 2D PSG APIs remain
  separate software acceptance cases.

- Custom C RF3 DSEQ now compares shaped TPPM and SPINAL stop preset 1
  in addition to the prior idle, TPPM CW and shaped default SPINAL cases.
  The original shaped TPPM uses 64 alternating states at 640 ticks.
  A newly compiled, instrumented original NVPSG fixture read `rnstop=1`
  and confirmed that its interlock suppresses the explicit TX-off while
  SPINAL owns RF3. Rust matches the original STOPEND and its idle gate,
  retains one full trailing state in the thermal bound, and rejects
  unclosed programs and invalid power before download. Two focused tests
  and four loopback cases passed, including archived DSEQ settings,
  one complete FID per success and abort acknowledgement before any FID.
  The locked macOS all-target/all-feature gate passed 235 tests and 1,174
  DDS simulator scenarios. Formatting passed. Clippy completed with
  warnings. Other presets and physical qualification remain pending.

- Plain DDS `go` now applies the verified first-element PSG channel labels
  to live CURRENT after compilation and RF validation, before a calling
  macro resumes. The CURRENT assignments and acquired groupcopy snapshot
  follow the original ordering, including a command after groupcopy.
  The workspace guard preserves newer channel and unrelated edits and
  rejects a changed or reloaded experiment. A macro event test checks
  immediate parameter reads, cancellation before compilation, changed
  workspace and lost worker. Bundle and non-DDS command behavior keeps
  its existing reply timing. Independent review compared the original
  `go` handoff with the desktop worker and typed record edits. The locked
  macOS all-target/all-feature gate passed 238 tests and 1,174 DDS simulator
  scenarios. Formatting passed. Clippy completed with its existing warnings.
  Physical-console qualification remains pending.

- Native custom C acquisition now retains C memory across generated FIDs
  within one compile, as NVPSG does. Each call still has a fresh event
  collector and bounded fuel, and every element receives RF and timing
  validation. Original four- and six-FID States runs exercise a running
  RF fine-power counter and the saved d2 origin. A distinct original
  grouped array verifies signed phase and that a shorter string clears
  the previous value's trailing bytes. Recompiling the first States
  experiment produces its original first-element state again. Review
  matched the controller records and checked the fresh Rust state,
  memory limits and thermal preflight. Six loopback scenarios verified
  completed and aborted acquisition. The locked macOS all-target/all-feature
  gate passed 239 tests and 1,180 DDS scenarios. Formatting passed and
  Clippy completed with warnings. Physical-console qualification remains
  pending.

- The unchanged Solidspack `decorcptan2d` C source compiles from saved
  400-MR States experiments. All controller and waveform records match
  both the four-FID constant and six-FID tangent contacts, including
  concurrent programmed RF2 decoupling and the separate RF3 SPINAL
  readout. Independent review checked the 19,200-tick RF3 contact,
  original phase ordering, thermal bound and each controller's shutdown.
  The typed timing edits reproduce an original Vnmrbg replay with the
  default indexed limits and directly edited maximum and step. The
  archive retains the record headers and both current and archived
  acquisition timings match. Normal native stock `go` also reports the
  times to the calling macro. Rejection tests cover an unowned RF2 gate,
  a command targeting transmit power and an invalid indirect time.
  Three complete and three aborted simulator acquisitions passed. The
  mixed abort retains three FIDs and rejects a full transform of the
  incomplete pair. Physical-console qualification remains pending.
  The locked macOS all-target/all-feature gate passed 241 tests and 1,186
  DDS simulator scenarios. Formatting passed. Clippy completed with
  warnings. The Ubuntu 24.04 locked build and focused controller,
  macro and mixed-abort tests also passed.

- The first-generation Mercury host-protocol fixture verifies the original
  TCP abort request, UDP registration and unregistration, and polling
  with a new local socket after busy, dropped and truncated status. Only
  a complete subsequent IDLE can confirm cleanup in the fixture. Six
  focused Acqproc tests passed. Daemon scheduling, console transfer,
  callback integration and FID uplink remain separate software tasks.
  Physical-console qualification remains pending.
  The locked macOS all-target/all-feature gate passed 242 tests and 1,186
  DDS simulator scenarios. Formatting passed and Clippy completed with
  warnings.

- MAGICAL groupcopy preserves complete parameter records, copies a named
  group or replaces the destination tree, and keeps the raw and parsed
  PROCESSED views aligned. Five focused checks replayed original Vnmrbg
  records, including 2D processing after CURRENT and PROCESSED diverged,
  3D plane extraction, and successive svf saves with unchanged acquired
  FID bytes. The displayed 2D grid matched the original at relative RMS
  1.439e-7. GLOBAL and SYSTEMGLOBAL serve as sources. Remaining 3D
  parameter exceptions and TEMPORARY lifecycle are tracked above.
  The locked macOS all-target/all-feature gate passed 243 tests and 1,186
  DDS simulator scenarios. Formatting passed and Clippy completed with
  warnings.

- MAGICAL paramcopy copies the complete original parameter record with
  the requested destination name. A focused test replayed legacy
  Vnmrbg for rename, protected metadata and enumerals, missing sources
  and return values. It also checks Latin-1 records, duplicate record
  rejection and independent cross-tree copies. The locked macOS
  all-target/all-feature gate passed 244 tests and 1,186 DDS simulator
  scenarios. Formatting passed and Clippy completed with warnings.

- Three-transmitter Pbox readout on the single-receiver VARDDS site.
  Six original NVPSG records match RF2 SPINAL or CW through the RF3
  Pbox pulse and receiver window, including the original phase and width
  mode boundaries, a three-element pulse-width array and sub-50 ns
  receiver recovery. The ordinary programmed stop is 819,920 ticks.
  Short-start recordings verify 819,680 and 819,685 ticks. Scoped DDS
  completion and abort runs preserved only complete FIDs. An RF2 heat
  test rejects the active readout at a site limit that accepts the same
  preparation with inactive readout. Archive and CURRENT label checks
  match the original. The locked macOS all-target/all-feature gate
  passed 245 tests and 1,198 DDS simulator scenarios. Formatting passed
  and Clippy completed with warnings. Physical qualification is pending.

- TCP upload warning review. A 1,030-FID replay with one original-format
  warning per FID completes and reports 32 individual codes plus the
  remaining count. Replays interrupted by a hard stop or truncated payload
  report the earlier warning and leave no partial archive. A loopback
  warning burst after the final FID still reads the genuine split terminal
  fault and preserves both FIDs. A real abort or CASE stop uses its own
  acknowledgement deadline. Thirty-one focused INOVA and Mercury TCP tests
  passed. The locked macOS all-target/all-feature gate passed 247 tests and
  1,198 DDS simulator scenarios. Formatting passed and Clippy completed
  with warnings. Physical qualification remains pending.

- DDS effective console review. A saved custom xgate experiment with an
  absent or stale ID fails before iCAT controller records are generated.
  ID-less replay is rejected on iCAT before transfer. Custom PSG can read
  the effective ID without adding the transient field to the archive.
  Three original NVPSG captures compare complete controller records for
  VARDDS, DD2 and 400-MR DD2. The original DD2 records keep 30 and 40 ns
  as two and three ticks, and VARDDS omits both delays. Lowercase DQCOSY
  and HSQC produce the same records as the canonical names. Eight
  focused completion and abort cases ran with compiler auto-discovery
  and RUSTNMRJ_PSG_CC unset. The locked macOS all-target/all-feature
  gate passed 250 tests and 1,204 DDS scenarios, including 24 iCAT custom
  C scenarios. Formatting passed and Clippy completed with warnings.
  Other stock short-delay branches and physical qualification remain open.

- Native sample handling review. TCP and DDS return the signed sample
  location and the probe-detection bit through readhw loc, and readhw
  eject returns the legacy zero while hardware confirmation uses live
  eject-air status. Autosampler, duplicate, inactive, string and unknown
  tray settings fail before any write. The RTPS simulator verifies interim
  status polls throughout ten seconds of seating. Nowait returns without
  a confirmation, and confirmation timeout submits no retry. The locked
  macOS all-target/all-feature gate passed 253 tests and 1,204 DDS
  scenarios. The same pinned binary reran the eight numerics checks after
  restoring the original reference-grid links. Formatting passed and Clippy
  completed with warnings. Robot workflows and physical-console
  qualification remain pending.

- Lock calibration review. The DDS test checks the original XPARSER batch
  and requires matching readback for lockpower, lockgain, lockphase and z0.
  The hardware worker's response reaches the DDS experiment constructed
  by plain go. DDS accepts 63 dB and rejects 64 dB before XPARSER. INOVA
  accepts and confirms 68 dB and rejects 69 dB before issuing a write, in
  line with the original X interpreter. The original DDS startup fixture
  independently compares all four calibration words. The locked macOS
  all-target/all-feature gate passed 255 tests and 1,204 DDS scenarios.
  Formatting passed and Clippy completed with warnings. Physical
  qualification remains pending.

- Mercury metadata and RF routing review. Six fresh original Mercury-VX
  compilations match their respective high/low or low/high controller
  code, RT parameters and tables when rfband is changed or absent.
  The compiler still checks the calibrated frequencies and power limits.
  Native and original-bundle acquisition preserve saved dp, including
  dp=n, while the FID file stores four-byte signed samples. The independent
  bundle oracle uses original raw record bytes and the simulator returns
  a sample of -70,000. Fourteen focused Mercury tests passed, including
  first-generation Mercury cases. The locked macOS all-target/all-feature
  gate passed 256 tests and 1,204 DDS scenarios. Formatting passed and
  Clippy completed with warnings. Physical-console qualification is pending.

## Physical-console qualification

Native writes are restricted to loopback simulators. Physical qualification
requires an attached console, its firmware and calibrated site and probe.
For each supported configuration, capture console identity and channel/receiver
mapping, measured RF output, timing, thermal limits and interlocks, gradients,
sample handling, data integrity, and RF shutdown after abort. Compare those
observations with the site’s original OpenVnmrJ run. This qualification is
pending independently of the offline software work above.
