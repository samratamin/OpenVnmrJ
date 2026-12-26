# 400-MR compiled program fixture

`400mr-dual-onepulxyr*.par` contains original NVPSG files for eight controllers
with the synthetic VARDDS setup `rcvrstype='m'`, `rcvrs='yy'`, and
`rfchannel='132'`. Each programmed cycle produces two archive blocks. The
loopback peer can send DDR2 first, include a block-size update, abort with an
unpaired upload, or send a key that disagrees with the discovered writer.
The native compiler is compared with the original scalar, array, unequal
gain and timing, and zero-X/RF2-off programs. The paired site records are
synthetic calibration fixtures for the offline simulator.

`400mr-dual-tancpxyr*.par` captures the original paired C13/N15 experiment
on the same calibrated RF1/RF3 route. The comparisons include TPPM and CW,
inactive RF2 readout, and an array of the Y contact amplitude.

`400mr-rf3-jmasnca2d.par` and `400mr-rf3-jmasnco2d.par` exercise the saved
States phases, indirect evolution, constant on-carrier HY contact and
r-SNOB waveform. `400mr-rf3-fsredor*.par` covers original centered RF1/RF3
waveforms, rotor timing, fine power, unequal widths, and abort.

`400mr-hostrxphase*.par` captures custom receiver step size and phase in
implicit and explicit sampling windows across saved d2 increments.

`400mr-dual-hetcorxyr-*.par` contains original paired HETCOR controller
records for positive indirect delay, a signed offset, and single elements.
The zero-start array carries only its input because the original stops
before writing a valid controller program.

The original `400mr-rf3-dcp2tan3drad*.par` and
`400mr-rf3-dcptan3d*.par` controller fixtures cover phase ordering, rotor
mixing, SPC5 waveforms, and the verified CW, programmed and inactive
decoupling modes.

`400mr-hostforceinit.par` captures a custom C PSG compiled by original NVPSG.
It exercises `F_initval` with positive and negative fractional operands, a
clipped positive value, and a real-time loop count, alongside legacy pulse
spellings and ordinary `initval`. The comparison includes low-core and all
six controller streams.

`400mr-rf3-onepuldec2-*`, `400mr-rf3-tancpxdec2-*`, and
`400mr-rf3-decorcptan2d-*` use untouched stock PSG routines with the synthetic
three-transmitter site. The records cover simultaneous H TPPM and Y SPINAL,
Y CW, an inactive H or Y channel, and both States phases at two F1 delays.
The simulator compares all seven controller streams and returns or aborts the
same saved experiment. Shaped pattern identifiers follow NVPSG allocation
order across channels.

`400mr-rf3-redor*.par` contains original NVPSG programs from the four
stock Solidspack REDOR1 and REDOR2 pulse sequences. The fixtures cover
CW or off mixing, the RF3 toggle, symmetric pulse spacing and RF3-inactive
startup, unequal refocusing widths, and saved arrays. Complete and aborted
acquisitions run against the local DDS simulator.

`400mr-rf3-ineptxy*.par` captures the stock X/Y INEPT variants on the
three-RF, single-DDR site. The cases include the original equal-width
tie, unequal simultaneous widths, refocused variants and a constant HY
contact. Readout is compared in original NVPSG controller order.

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

`400mr-cosy-streaming.par` captures stock `COSY.c` across 70 indirect
increments, using the original NVPSG with its standard inline CHEMPACK
definitions. The simulator initially grants 66 named buffers per board
and replenishes three at a time after acquisition begins. It checks all
six controller streams and confirms that an abort during the unfinished
download retains the first complete FID.

`400mr-s2pul-mixed.par` and `400mr-s2pul-long.par` were compiled by the same
offline NVPSG. The mixed experiment uses `d1=0.43`, `d2=0.016`, `nt=24`,
`p1=10`, `pw=14`, `rof1=8`, and `rof2=12`. The long-delay experiment uses
`d1=1.2`, `d2=0.9`, `nt=19`, `p1=4.1`, and `bs=0`. The tests compare the startup, per-scan, and low-core buffers for all six
controllers with the originals. The RTPS simulator also downloads the
mixed sequence.

The native 400-MR tests use only the site `conpar`, `global`,
`nuctables/lockfreqtab`, and the applicable source or shape files. The
original compiled files in each experiment directory are comparison data.
The compatibility test for the legacy bundle inspection command uses
`400mr-s2pul.par`, `400mr-128-cal.par`, and `400mr-carbon-cal.par` as references.

- `400mr-site-edited.par` covers changed observe and decoupler frequencies
  and coarse powers, receiver gain and delay, sweep width, sample count,
  pad, and hard pulse widths. The simulator applies these changes to the
  base experiment's saved settings.
- `400mr-cosy-native.par` and `400mr-cosy-five.par` cover three and five
  indirect increments. `400mr-dqcosy.par` covers four indirect increments,
  the DQCOSY pulse-delay correction, and an odd final TPPI increment.
  `400mr-dqcosy-states.par` covers both phase settings for each increment
  and verifies the native 2D transform with the saved F1 coefficients.
  `400mr-dqcosy-pfg.par` exercises stock gradient preparation and abort.
  `400mr-gcosy.par` exercises encoding and decoding gradients of opposite
  signs and the native 2D transform.
- `400mr-cosy-sat-floor.par`, `400mr-cosy-sat-offset.par`,
  `400mr-gcosy-wet.par`, `400mr-gcosy-sat-wet.par`,
  `400mr-dd2-gcosy-sat-wet.par`, and `dd2-cosy-sat-wet.par` come from
  the original stock `COSY.c` and `gCOSY.c` using the calibrated original
  two-RF NVPSG profiles and installed `MRExcite.RF`. These three-FID
  captures exercise the relaxation delay floor, restoration of a nonzero
  carrier offset, odd TPPI phase, fractional WET attenuation, and WET
  gradient recovery. Each fixture checks all six controller streams and
  executes both completion and a firmware-confirmed abort in the
  simulator. The compiler tests also reject missing WET shapes and RF1
  heat that exceeds the site limit within a pulse, across scans or
  across FIDs before opening the transfer.
- `400mr-rf3-passive.par` and `400mr-rf3-trapdorycpx-*.par` were compiled
  using stock NVPSG and the synthetic site in `sites/400mr-rf3`. The site
  uses three VARDDS transmitters, one DDR, and explicit logical mapping `123`.
  The passive startup uses H1, C13 and N15. The solid-state capture uses
  C13 on RF1, H1 on RF2 and N15 on RF3 from the 400-MHz nucleus table.
  The two-element continuous-decoupling capture arrays RF3 fine power
  through a 240 µs gate, followed by the saved 300 µs recovery. Single-FID
  captures use TPPM, SPINAL or a disabled proton decoupler. Tests compare
  all seven controller streams, including startup routing and waveform
  records, and exercise completion, abort and controller discovery. The
  site is an offline fixture. Physical RF and probe qualification require
  the instrument's site configuration and calibration.
- `400mr-hostecho.par`, `400mr-hostshape.par`, and `400mr-hostloop.par`
  come from the source in `psglib` and applicable waveform in `shapelib`.
  The loop fixture covers scalar C declarations, a branch, and repeated
  pulses with a host-side loop. `400mr-hostadvance.par` comes from C
  source with a local header, function, struct array, string parameter,
  and negative z-gradient. `400mr-hosttable.par` verifies a packed
  observe phase table and its receiver phase assignment. Set
  `RUSTNMRJ_PSG_CC` to a WASM-capable C compiler to run the C source
  comparisons, the instruction-limit test, and the C simulator cases.
- `400mr-hostduplex.par` uses dynamic coarse and fine RF levels on
  both channels, an RF2-only pulse, and a centered simultaneous H1/C13
  pulse. The paired 2D `400mr-hostduplex2d.par` exercises saved phase
  values, recomputed `d2`, and F1 TPPI through `initval`.
  `400mr-hostgradient2d.par` also applies and clears a continuous
  negative z-gradient and changes real-time and receiver phases
  between pulses. `400mr-hostdecshape.par` loads the same RF shape
  separately on RF1 and RF2 and verifies controller-specific playback
  and sequence-wide waveform numbering.
- `400mr-noesy.par` and `400mr-noesy-zq.par` use stock NOESY with three
  States-TPPI pairs and a negative mixing gradient. The latter also
  covers rectangular steady-state preparation, a named zero-quantum
  RF waveform at a different coarse power, and a held z-gradient.
  The simulator exercises both completion and running abort.
- `400mr-onepul-tppm.par`, `400mr-onepul-spinal.par`, and
  `400mr-hahnecho1d.par` use the stock solidspack sequences. The original
  compiler generated the Hahn echo with 5 and 12 µs hard pulses and TPPM
  running before the first pulse through the end of acquisition.
  `400mr-tancpx.par` covers a constant CP contact. The linear and tangent
  variants compare ramps on opposite RF channels and different
  contact durations. The tangent experiment uses a separate SPINAL
  decoupler pattern in the same RF controller.
  `400mr-tancpxhahnecho.par` compares ramped CP followed by a refocusing
  pulse during SPINAL, including the trigger edges around contact and
  the echo's receive and decoupling timing.
- `400mr-exsy-tppm.par` and `400mr-exsy-spinal.par` cover paired solid-state
  EXSY with two separate proton decoupling windows per scan. The SPINAL
  case applies proton RF during mixing. The reference comparison checks
  the special zero-duration stop at the first indirect increment.
  The simulator also checks saved F1 timing and abort after the first FID.


- `400mr-hosthwloop.par` compares a firmware hard loop and nested
  real-time counter loops. `400mr-hostprogloop.par` keeps programmed
  RF2 decoupling active across a hard loop and then runs a gated
  waveform on RF1. `400mr-hostprog2d.par` starts and stops RF2
  decoupling inside the loop and uses saved synchronous decoupling
  during acquisition. The loop count changes with the saved phase.
  `400mr-hostspinlock.par` compares the firmware multipattern calls
  and DEC waveforms on both RF channels.
- `400mr-hostrtacq.par` has a transient-dependent hard loop under
  programmed RF2 decoupling and an explicit acquisition followed by
  a delay. `400mr-hostwinacq.par` has a loop that can execute zero times
  and six FIDs acquired in two contiguous segments. The original lock
  record has a zero skip offset. The test expects a three-word skip past
  the loop terminator, as required by the zero-count branch in A32Interp.
  The original records remain in the fixture. The segmented sequence
  also exercises a running abort and native 2D processing.
- `400mr-hsqc.par` verifies multiplicity editing, phase-sensitive
  real-time arithmetic and synchronous C13 acquisition decoupling.
  `400mr-wise.par` uses the original stock `wisetancp2d.c` in paired
  acquisition mode with a proton tangent ramp and SPINAL. The simulator
  checks the six controller downloads, F1 processing, and running abort.
  `400mr-tancpxt1.par` checks ramped CP inversion recovery across three
  saved `d2` values and preservation of the recovery array in the FID.
- `400mr-ghsqc.par` verifies H1/C13 pulse alignment, opposite
  decoding gradients, and acquisition decoupling that advances its
  waveform phase between scans. `400mr-noesy-cpmg.par` exercises the
  stock Chempack echo train. `400mr-ghsqc-tango.par` combines TANGO
  preparation, CPMG, and synchronous acquisition decoupling.
  `400mr-tancpxecho.par` and `400mr-ssecho1d.par` cover the solid
  echo phase tables and relaxation trigger. `400mr-onepuldpth.par`
  covers the two refocusing pulses and their separately set RF level.

- `400mr-hmqc.par` and `400mr-ghmqc.par` compare States-phase HMQC
  and gradient-selected transfer with TANGO and status-C C13 decoupling.
  `400mr-hmqc-bird.par` tests BIRD, non-gradient steady-state preparation,
  and CPMG. `400mr-hmqc-wet.par` and `400mr-noesy-wet.par` test fractional
  and integer WET power setup and NOESY's two WET placements.
- `400mr-onepultoss.par` and `400mr-tancpxtoss.par` cover 7.2 kHz
  direct and ramped-contact TOSS4 with separately calibrated carbon power
  and proton SPINAL during the train and acquisition.
- `400mr-hosttabmath.par` exercises scalar and table arithmetic that
  changes the saved phase cycle. `400mr-hostrotor.par` broadcasts the
  firmware rotor trigger with a count derived from the transient index.
  The DDS simulator checks the controller records, data return and running
  abort. The one-FID rotor and CP TOSS4 tests abort while the host is
  waiting for the first FID. Physical rotor pulses are supplied by the
  MAS hardware.
- `400mr-ghmbc.par` compares six original gHMBC elements with a two-stage
  J filter, S6 pulse, decode gradients, and C13 acquisition decoupling.
  The three `400mr-roesy-*.par` cases compare CW, TROESY, and DANTE
  mixing with a gradient z-filter and 2D phase pairing.
  `400mr-roesy-flip.par` adds the RF1 flipback shape and fine phase reset.
- `400mr-twopul.par`, `400mr-tancpht1.par`, and `400mr-satrec1d.par`
  cover three saved recovery delays each. The original satrec1d RF1
  record includes the RF-gated saturation waveform.
- `400mr-hostbranch.par`, `400mr-hostphases.par`, and `400mr-hostptable.par`
  compare original NVPSG records for real-time branches, standalone RF1
  and RF2 phase setters, and direct table phases on hard and shaped pulses.
  `400mr-hoststep.par` checks a fine phase table on RF1 and a fine phase
  register on RF2 with separately configured step sizes.

- The four `400mr-tocsy-*.par` mixing patterns compare original MLEV17,
  MLEV17c, DIPSI-2, and DIPSI-3 loops, shaped flipback, and States-TPPI.
  `400mr-ztocsy.par` compares both RF shapes and their gradient timing.
  `400mr-tocsy-sat.par` and `400mr-roesy-sat.par` add off-carrier and
  on-carrier presaturation respectively. The two NOESY saturation cases
  compare the mixing windows alone and with relaxation presaturation.
- `400mr-onepult1rho.par` compares zero and nonzero saved spin-lock
  durations and separate mixing and acquisition decoupling.
  `400mr-onepulhrr.par` compares rotary-resonance power, phase reversal,
  and the MAS-derived interval. The two HETCOR cases compare FSLG
  waveforms, States phase pairs, and both directions of the CP ramp.
- `400mr-hostretune.par` compares RF1 and RF2 retuning, amplifier
  blanking, and RF carrier restoration. `400mr-hostsimshape.par`
  checks simultaneous hard and shaped pulses, waveform timing on both
  transmitters, and centering with unequal widths.

The simulator compares all controller records, including both decoupling
and shaped observe patterns, and decodes the corresponding uploaded FIDs.
The running abort cases use the original master1 exception encoding in
the FID status block. The transfer cancellation case checks that the
parser and receiver remain inactive. One simulator case drops the first
capacity reply and requires the host to retry the query before download.

- `400mr-ghsqcad.par` and `400mr-ghsqcad-edit.par` verify paired phases,
  shaped C13 adiabatic transfer, and the saved power changes. The edited
  case also uses a refocusing waveform and TANGO preparation.
- `400mr-tancpxt1rho.par` and `400mr-tancpht1rho.par` compare spin-lock
  arrays including a zero width, separate carbon and proton power levels,
  tangent CP, and TPPM through acquisition.
- `400mr-tancpxfslg-fr.par` and `400mr-tancpxfslg-to.par` compare RF
  patterns and timing for proton FSLG acquisition with each CP ramp
  direction.
- `400mr-hostloadtable.par` verifies file-backed phase cycling using
  `tablib/MRReadback`, with block repeats, per-element repeats, DIVN,
  arithmetic, and receiver phase assignment.
- `400mr-hosttableops.par` uses the original NVPSG and the custom source
  in `psglib`. It checks the controller opcodes for bounded writes to a
  32-bit phase table, zero-run counting in packed and unpacked tables,
  and pulse and receiver phase lookup.
- `400mr-tancpxflip.par` verifies the carbon flipback phase cycle and
  the decoupling window across the flipback and acquisition.
- `400mr-hostpairtab.par` verifies firmware table lookups for centered
  hard and shaped pulses, including distinct tables on the two RF
  channels, reused tables, and a single active channel.
- `400mr-homo2dj.par` and `400mr-hetero2dj.par` compare three magnitude-mode
  J-resolved increments. HETERO2DJ covers the centered two-channel
  refocusing waveform and the saved power restoration before acquisition.
- `400mr-onepulcpm-{0,1,2}.par` and `400mr-tancpxcpm-{0,1,2}.par`
  compare decoupling off, CW, and cosine phase modulation. The offset case
  verifies the phase accumulator and waveform segment repeats.
- The three `400mr-hetcorlgcp2d*.par` fixtures verify the refocused
  FSLG interval, States-TPPI cycling, and both RF directions for
  offset CP, including shaped and constant contact.
- The `400mr-gdqcosy*.par` fixtures verify gradient-selected
  double-quantum evolution, CPMG and both steady-state preparations.
  `400mr-gdqcosy-wetc13.par` and `400mr-hmqc-wetc13.par` compare C13
  WET blanking, programmable decoupling, carrier, and power restoration.
- `400mr-hostgates.par` verifies custom C PSG receiver switching,
  RF spare-line control, a table-phased pulse, and `statusdelay`.
- `400mr-ghmbcad.par` verifies the adiabatic carbon pulse pair, saved
  RF settings, and gradient selection in six paired HMBC elements.
- `400mr-cpinad2d-{tppm,spinal}.par` verify six elements of refocused
  solid-state INADEQUATE, including the mixing and acquisition RF patterns.
- `400mr-hostpbox.par` verifies saved Pbox headers, single and simultaneous
  shaped pulses, and programmed DEC playback from a custom C sequence.
- `400mr-tancpxedit-{tppm,spinal}.par` verify both depolarization
  and repolarization intervals, phase assignments, and RF power.
- `400mr-tancpxtoss5.par` verifies the five-pulse rotor-period timing,
  fine cogwheel phases, and proton decoupling from the original sequence.
- The MQMAS and STMAS fixtures compare all 21 stock sequence names
  using saved quadrupolar nuclei, including DFS waveforms, FAM loop timing,
  zero filters, selective echoes, and split delays. Additional fixtures
  cover whole echoes, single increments, repeated conversion loops, carrier
  offsets, and all proton decoupling modes.
- `400mr-onepuldfs.par`, `400mr-onepulsfs.par`, and
  `400mr-hahnechodfs1d.par` cover double- and single-frequency sweeps,
  direct excitation, and the 1D Hahn echo using the original controller
  records for aluminium, sodium, and rubidium.
- `400mr-hostparam.par` verifies custom C PSG optional lookup, CURRENT
  activation, and numeric array reads against the original compiler.
- `400mr-hostquad.par` and `400mr-hostquad-carbon.par` verify RF1
  gating, coarse and fine power, and the original duty-cycle calculation
  with the saved aluminium and carbon profiles.
- `400mr-hostquadduplex.par` and `400mr-hostquadprog.par` compare simultaneous
  RF1 and RF2 pulses and controller timing through programmed proton
  decoupling and loops on the aluminium observe profile.
- `400mr-phasetest.par` covers back-to-back phase cycling. The TRAPDOR fixtures
  compare the observe pulses and RF2 irradiation under both nucleus mappings
  and with acquisition decoupling disabled.
- The QCPMG and CP-CPMG fixtures cover receiver gate windows, refocusing
  phases and pulse power, carbon and aluminium profiles, and proton
  decoupling on or off. The one-window case corrects the original lock
  controller's zero-count jump offset, as for the custom zero-count case.
- `400mr-hostinterleave.par` tests a custom PSG pulse between receiver windows.
- `400mr-hostforceinit.par` compares original FRTINIT writes before and after
  a delay, signed rounding and saturation, and the legacy hard and shaped
  pulse spellings across all six controllers. It includes a paired loopback
  completion and abort case.

- `400mr-lgcp.par` and `400mr-lgcp-zero-tilt.par` cover the off-resonance
  Lee–Goldburg contact and the zero-tilt on-resonance setting.
  `400mr-spsmall.par` and `400mr-spsmall-cw.par` exercise signed fractional
  observe phases, TPPM, and CW decoupling. `400mr-rotorsynctest.par` uses
  the original MAS spinner configuration, rotor wait, and external gates.
  The simulator compares all controller records and verifies FID collection
  and abort.
- `400mr-hostxgate.par` verifies the master external trigger count, the
  other controllers' FIFO hold and resume, and acquisition and abort.
  The fixture exercises the original rounding of a fractional trigger count.
- `400mr-wiselgcp2d.par`, `400mr-wiselgcp2d-spinal.par`,
  `400mr-wiselgcp2d-cw.par`, and `400mr-wiselgcp2d-off.par` cover a saved
  six-FID States experiment with RF1 TPPM, SPINAL, CW, and off settings.
  The cases compare both CP waveform channels, the zero first evolution
  delay, and the optional proton tilt. They also exercise 2D processing
  and abort with the first complete FID preserved.
- `400mr-lgcp2d.par` and `400mr-lgcp2d-zero.par` compare the paired
  constant-amplitude phase ramps on both RF channels, including zero
  offsets and a zero first contact time. They use six FIDs and check
  the saved indirect timing and abort.
- `400mr-grad_rec.par`, `400mr-grad_profile.par`, and
  `400mr-onepulhspl.par` compare recovery, echo with a held acquisition
  gradient, and homospoil. The companion cases verify signed gradient
  amplitudes and CW or off decoupling. The fixtures use the original
  low-power PFG and a 512-point FID.
- The four `400mr-hostdseq` cases use the saved TPPM, SPINAL, CW, and off
  settings through the custom C PSG API and explicitly open and close the
  receiver. Controller records, FID collection, and abort are compared.
- The CP-RAD cases compare rotor-quantized mixing, ramped contact, and a
  zero first evolution delay. The three J-MAS cases verify both IPAP
  settings, constant-time refocusing, and the change from mixing to
  acquisition decoupling. Each case collects and processes six FIDs, and
  the abort cases retain the first complete FID.
- `400mr-hostrepeatacq.par` and `400mr-hostrepeatacq-off.par` collect
  four windows in one FID, with three repeats of the same receiver gate
  and RF1 pulse. The reference cases verify both programmed RF2 and
  decoupling off.
- The six recoupling experiments compare the saved BABA, C7, R14,
  SC14, and SPC5 waveforms, States acquisition, rotor timing, and RF2
  handoff. The C7 and BABA offset variants also cover an offset ramped
  contact, fine phase correction, and zero-phase SPINAL.
- The multipulse CP fixtures compare the saved BLEW, DUMBO, negative
  PMLG, and rotor-timed PIPS waveforms, including acquisition with PIPS off.
- `400mr-hostelements.par` verifies dynamic Solidspack phase tables,
  real-time variables, fine phase, and all six custom States elements.
- The three `400mr-hostcontact` cases compare constant CP, an offset
  RF1 tangent ramp, and a descending RF2 linear ramp from custom C.
- `400mr-hostvdelay.par` compares variable delays in 400-MR ticks and
  microseconds, with a table-driven and a fixed real-time register.
- The two SUPER cases compare the native time-synchronous F1 waveform,
  rotor-delay table and TOSS4 train with and without a saved transmitter
  offset. Each case acquires six States FIDs.
- The two RFDR fixtures compare the finite-pulse and constant-time
  PiThirds gates, including phase continuity across opposite offsets.
- The four aluminum-27 PRESTO fixtures compare R18 pulse programs,
  width and offset changes, and the original two-step and four-step
  transfer timing. PRESTO2 is covered with CW and with decoupling off.
- The aluminum-27 DIPSHIFT fixtures compare DFS, R12 or offset SR4
  evolution, and the transition to programmed or CW acquisition
  decoupling over six FIDs.
- The XX and XmX fixtures compare the raw 5 MHz sampling windows,
  receiver recovery, pulse phase, and all six hardware loop records.
- BR24 and MREV8 compare the longer cycles and independent
  transmitter recovery intervals with the original controller output.
- Quadrature BR24 and MREV8 and SWWHH4 compare the firmware phase lookup,
  real-time preparation widths, and raw sampling windows.
- `400mr-hostnestedacq.par` compares nested receiver loops in custom C PSG.
  Both loop counts are fixed and the 16 windows total the saved point count.
- The two windowed DUMBO cases compare the nested phase loop,
  RF power and blanking, raw acquisition, and tilt timing against NVPSG.
- The DUMBO and PMLG supercycle cases compare the table-driven phase
  steps, including negative PMLG winding and Fourier-generated DUMBO
  with and without its supercycle.
- Two WSAM cases compare the variable fine-power instruction, the
  phase and amplitude tables, and receiver timing at different rotor
  cycle counts and pulse widths.
- The three interrupted refocusing cases compare the saved RF2 pause,
  restart, and final stop with programmed, continuous-wave, and zero
  power decoupling.
- The two windowed PMLG 2D cases compare all six States records and
  their F1 waveforms with the original, including negative winding,
  a saved transmitter offset, and zero initial evolution.
- Shaped PMLG XMX is compared with and without a transmitter offset,
  including the waveform bytes and phase advancement each receiver cycle.
- The C7 INADEQUATE windowed PMLG cases compare three waveform
  downloads and all six controller timelines, including zero initial
  evolution and compensation for a negative C7 offset.
- `400mr-hostvartxpower.par` compares loop-controlled fine-power
  registers on both RF channels and the 400-MR factory step coefficient.
- Four C7 INADEQUATE DUMBO settings compare F1 shapes, F2 windows,
  receiver phase cycling, Fourier coefficients and supercycles, and
  zero or nonzero saved offsets.
- The two-RF `onepuldec2` and `tancpxdec2` cases compare programmed
  and continuous-wave decoupling with the original two-channel branch.
- The HSSMALL cases compare the eight-pulse receiver loop with
  positive and negative fine-phase settings.
- The PISEMA 2D cases compare the simultaneous carbon and proton FSLG
  patterns, powered proton tilt, and TPPM or CW readout over six traces.
- The PISEMA diagnostics compare each single-channel FSLG spinlock
  with the opposite RF gate enabled and disabled, including the
  observe and proton tilt timing and the original cross-polarization order.
- SAMMY compares simultaneous magic-sandwich RF waveforms with both
  zero and signed offsets, repeated elements, and the original proton gates.
- SAMMY MOIST covers the three-step transfer, optional prelock with
  compensation, zero-delay replay on later array elements, and signed
  carrier changes or programmed-decoupling interlocks during readout.
- The custom offset-delay fixture compares both RF channels, CW carrier
  hops, delay clamping, and the programmed-decoupling retune interlock.
- MAS APT covers both center-pulse duration orders, timed alignment of
  RF1 and RF2, and zero-duration FSLG windows with the original receiver phases.
- The custom FSLG fixture compares both simultaneous phase-offset
  waveforms, the saved waveform duration, and gate and receiver restoration.
- LG-FM CP uses a reference capture with the SFM element count set to
  one because the unmodified `getsfmpulse` produces an empty waveform.
  Three settings cover signed modulation, programmed or CW decoupling,
  and a zero-tilt acquisition with readout decoupling disabled.
- Standalone MOIST CP uses an isolated reference with `_dseqoff(dec)`
  inserted before carrier restoration. The original lacks this stop.
  The tests compare TPPM and CW readout, the linked transfer phases,
  optional prelock, and the finite decoupling window.
- The proton Hahn echo compares paired RF1 FSLG periods, optional
  short compensation pulses, and the heteronuclear RF2 readout.
- The Hahn echo also covers the default PMLG and SAM programs.
  The TPPM and SPINAL reference corrects an out-of-bounds pulse-width
  index and initializes the existing RF2 readout after waveform generation.
- The shaped one-pulse fixtures compare r-SNOB samples generated by
  the original Pbox, both carrier and phase offsets, and the calibrated
  coarse-power transitions and programmed or CW readout.
- Shaped refocusing and two-pulse fixtures compare rotor padding,
  coarse and fine power, the mixing-to-readout handoff, signed offsets,
  and d2 array elements above and below the original settling delay.

- The custom Fourier DUMBO fixtures use the original NVPSG with the supplied
  C source and saved coefficients. They cover a 32-step cycle and the full
  512-step cycle with a 1,024-entry table, ADC windows, and original timing.


The `vnmrs-s2pul.par`, `dd2-s2pul.par`, and `400mr-dd2-s2pul.par`
captures use the original NVPSG stock `s2pul` with `consoleIdNumber`
set to 0, 2, and 3, respectively, as the original `go` command supplies
it. The sequence includes both hard pulses and the intervening delay.
Both iCAT references use fractional RF powers of 45.5 dB and 18.5 dB
to exercise the original attenuator table. The simulator advertises
the matching console ID and compares the records for all six controllers.
The files contain controller instructions and saved parameters.

For these three additional console IDs the `cosy`, `onepul`, and
`tancpx` captures use the original stock sequences on the same site
configuration. The COSY experiment has five FIDs and fractional
observe power. The carbon experiments exercise the TPPM waveform and
the constant cross-polarization contact. The simulator checks all
controller records and firmware acknowledgement of abort.

`400mr-hostautotable.par` captures original NVPSG output for two
auto-increment RF phase tables, with a separate ordinary receiver table.
The RF1 phase table is read twice per scan with DIVN set to two. RF2
uses a packed binary phase table. RustNMRJ compares the definitions,
lookups, timing, and power operations as part of the six-controller
acquisition and abort test.

The `vnmrs-exsy-tppm.par` and `vnmrs-mqmas3qdfsspltse2d.par`
captures exercise the original two-channel VARDDS startup on console
ID 0 with paired indirect phase cycles, decoupling and shaped RF.
The simulator compares all download payloads and checks the FID
count and abort acknowledgement.

The DD2 and 400-MR DD2 EXSY, `gHSQCAD`, MQMAS, and STMAS captures use
stock NVPSG with console IDs 2 and 3. The six-FID experiments exercise
paired phases, z-gradients, the saved sech pulses, DFS, and TPPM or WALTZ
decoupling. The RTPS tests compare every downloaded controller instruction
and waveform and check acquisition and abort acknowledgements.

The liquid 2D iCAT captures use original NVPSG on console IDs 2 and 3.
The three- and six-FID experiments cover gradient DQ-COSY, NOESY, ROESY,
TOCSY and zTOCSY, gHSQC, gHMBC, BIRD HMQC, and the two J-resolved sequences.
The RTPS tests compare each controller and pattern record and run fresh
acquisition and firmware-acknowledged abort for every saved experiment.

`400mr-lock-edited.par` was compiled with edited lock gain, phase, power,
and Z0 in the original site's global tree. The native test applies the
same calibration as confirmed console readback and compares the entire
controller download without rewriting its site files.

The custom C iCAT captures were generated by the original NVPSG on both
DD2 console IDs. They cover hardware loops, nested and phase-timed ADC
windows, programmable decoupling and spinlock, and a programmable RF2
fine-power step. The simulator compares the resulting controller records
and asks the firmware endpoint to acknowledge abort.

The additional DD2 and 400-MR DD2 captures cover DQCOSY, gCOSY, HSQC,
adiabatic HMBC, gradient HMQC, and six solid-state sequences. Original records
exercise paired phases, hard and shaped RF, TOSS, spin-echo timing, and
saved mixing delays. The RTPS scenarios compare every controller record,
return the expected number of FIDs, and confirm the firmware abort.


The five `400mr-rf3-dcptan-*.par` captures compare the stock constant HY
and YX contacts, including RF2 CW during YX transfer, TPPM or SPINAL
acquisition, disabled acquisition decoupling and zero RF1 fine power.
Each case runs through the simulator for completion and acknowledged abort.

### Three-transmitter Pbox records

The three `400mr-rf3-pboxonepul*.par` captures use the synthetic `123`
VARDDS site with one DDR receiver. The fixtures cover three r-SNOB pulses,
an RF3 pulse longer than both other pulses, signed per-channel offsets and
a saved two-element RF3 offset array. Readout covers TPPM, CW and inactive
RF2. Controller records include the RF3 waveform and matched pulse centers.

### Custom RF3 hard-pulse records

`400mr-rf3-rnrfthree-{active,idle,array}.par` stores the original NVPSG
controller output from the custom source in `sites/400mr-rf3/psglib`. The
three profiles exercise RF3 fixed power, phase tables and blanking, a hard
pulse with recovery delays, a timed gate, zero-width and inactive RF3, and
a two-element saved RF3 width array. The low-core and Acode records are
compared for all seven controllers. The loopback simulator runs completion
and firmware-confirmed abort for each fixture.
