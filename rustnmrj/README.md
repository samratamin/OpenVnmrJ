# RustNMRJ

RustNMRJ is a replacement workstation for OpenVnmrJ. The design goal is
the familiar VNMR workflow and command language with a modern Rust desktop,
simple installation, and an open native runtime without Java. The current
desktop opens and processes archived data in a VNMR-style workspace.
The default desktop starts no Java or legacy VNMR processes. On macOS and Linux,
Rust compiles supported INOVA experiments and exercises the original firmware
protocols for INOVA, 400-MR, DDR, and Mercury-VX / Mercuryplus. The native
control paths are currently limited to loopback simulators. A physical console
can be queried for status.

## Run the desktop

From the checkout, build with Rust 1.89 or later.

```sh
cd rustnmrj
cargo run --locked
```

On a minimal Ubuntu X11 installation, install the desktop runtime libraries
before launching the preview.

```sh
sudo apt install libxkbcommon-x11-0 libgl1 libegl1 zenity
```

Build a portable package on the platform you plan to run it on with Python
3.11 or later. Use its Cargo
target triple and the complete Zig 0.14.1 distribution to include custom C PSG.
The following example builds a local macOS arm64 app.

```sh
cargo build --release --locked --target aarch64-apple-darwin
python3.11 tools/package_desktop.py aarch64-apple-darwin \
  target/aarch64-apple-darwin/release/rustnmrj target/RustNMRJ.app \
  --zig /path/to/zig-distribution
target/RustNMRJ.app/Contents/MacOS/rustnmrj --inspect-example
```

On Linux, use the native Cargo target triple and a new package directory in
place of the `.app` destination. Launch the `rustnmrj` executable inside that
directory. Build Linux packages on the oldest Ubuntu release you plan to
support so the executable links against that release's system libraries.
The existing Ubuntu 26.04 x86-64 build requires `GLIBC_2.43`.

The package carries the example FID, starter macros and templates next to the
executable. The example shape in `vnmr-resources/shapelib` is available for
site-library setup. Native acquisition resolves shapes using the user's and
the configured site's libraries. Configure the console with your site's
existing calibrated installation and parameter files. macOS packages created
by this tool use a local ad-hoc signature.

The main workspace keeps the VNMR menus, Locator file browser, command line,
graphics controls, and **Start**, **Acquire**, and **Process** parameter tabs visible
together. Use **File → Open** or drop a `.fid` folder to retrieve a saved experiment.
**File → Open Data File** accepts a bare `fid` or processed data file. **Start**
shows sample information and archive notes. **Acquire** shows saved acquisition
parameters. **Process** provides the current transform, display, and phase controls.

In the graphics canvas, click with the left and right mouse buttons to place
cursors, use **Expand** to show the selected region, and scroll to change the
vertical scale. **Full** restores the full width. The spectrum uses a descending
axis and the saved display region when the archive has the necessary metadata.
It uses ppm when the archive supplies a usable frequency reference.
The initial example comes from the checkout's OpenVnmrJ FID library.

For a quick headless archive check run
`cargo run --locked -- --inspect ../src/common/fidlib/fid1d.fid`.

Phase-sensitive `wft2d` accepts 16 numeric coefficients for four saved FIDs
per increment. `wft2da` accepts the saved `f1coef` or one quoted
coefficient string. This supports the original `gHMBCmeAD_process`
selector and the paired receiver ordering used by the 400-MR. The original
comparison covers full phase-sensitive processing. The four-trace path
requires time-domain solvent filtering to be off.

On INOVA and Mercury, a firmware stop can finish returning data before it
is ready to accept another write. RustNMRJ preserves complete FIDs, waits
for the matching channel-1 stop and `SYSTEM_READY`, and logs an unconfirmed
cleanup if that sequence is missing. The in-process reservation then holds
further acquisition and hardware-setting requests for that console.

DDS acquisition renews the firmware upload window using the count of
validated transfers. In a paired run the slower active receiver determines
when credit advances. For large FIDs the starting window is reduced to
limit buffered payload. Abort stops authorizing new uploads and retains
complete archive blocks already received.

## Use VNMR commands

The VNMR command field stays above the graphics canvas.
Use the usual spelling for the native commands currently available:

- `rtx('template','current','keep','noclear')` loads eligible template
  records while preserving locked CURRENT settings. `'rt'` also imports
  unlocked template records and `'clear'` removes the lock from copied records.
- `fread('file','current')` merges an imported parameter set. Use
  `fread('file','usertree')` for an independent scratch tree and
  `fread('','usertree')` to clear it. `getdim('archive.fid')` reads that
  archive through the stock macro.
- `setprotect('parameter','on',16384)` updates the protection mask in
  CURRENT. It supports `set`, `off`, `clear`, `getval`, `ison` and `list`
  in CURRENT or USERTREE. The mask stays with the in-memory parameter
  record and can be saved separately. Saved FID files are untouched.
- `rtv('archive','phase','$values'):$count` imports every saved phase into
  the active macro. `$values[2]` reads the second element.
- `rt('path')` opens a VNMR experiment directory.
- `svf('path')` or **File → Save FID As…** saves a VNMR `.fid` archive with the
  acquired settings, current processing and display edits, experiment text,
  acquisition log, and sampling schedule. Relative names resolve beside the
  current archive. Use `'nolog'`
  to omit the source log, `'replace'` to replace the standard files, or
  `'force'` to replace the full destination archive. Existing macros can pass
  `'nodb'` and request the saved path as a return value.
- `svp('path')` or **File → Save Parameters As…** saves the current settings
  and experiment text to a reusable `.par`. Open it with `rtp('path')`.
  The same overwrite options apply, and RustNMRJ macros can request the saved path.
- `rtv('path','name'):$value` reads a saved parameter without opening or
  changing the current experiment. Append a one-based index after a parameter
  name to read an array element. Use `rtv('path','noabort','name'):$value`
  to leave the return variable untouched when the archive or value is missing.
- `rtp('path')` recalls parameters and experiment text while retaining the
  opened FID. The optional `'nomenu'` leaves the current parameter page open.
  `rt('path')` opens the FID when present and accepts parameter-only archives.
  `RT` and `RTP` are accepted too. `svp` uses CURRENT, and `svf` combines the
  acquired data and acquisition settings with CURRENT display and processing
  settings. Regulated and VFS archives use their original restore procedures.
- `df` displays the FID.
- `ft` processes the selected trace. `wft` supports exponential
  and Gaussian weighting and reports weighting functions that are still
  missing. Both use saved FID point shifts, FID phase, and frequency shifts.
  Transforms use the acquired sweep width and point count. A successful 1D
  transform restores the acquired group to CURRENT while keeping the current
  processing settings.
  `ft('dodc')` and `ft('nodc')` select the direct time-domain DC correction.
  Set `proc='lp'` to use the saved forward or backward linear prediction
  recipe. As in OpenVnmrJ, the transform uses the first saved value of arrayed LP parameters.
- `dc` fits a 1D baseline to the edges of the displayed spectral region.
  Use `dc(n)` to set the edge window in points and `cdc` to clear the correction.
  The FID stays intact and `svf` stores the fitted `lvl` and `tlt`.
- `ds` displays the spectrum. `rp=`, `lp=`, and `fn=` set phase and transform
  parameters for the current display or the next transform, as appropriate.
- A query such as `sw?` or `seqfil?` shows the current VNMR parameter value.
- The up and down arrows recall commands. **Text Output** shows the transcript.

Use `gettype('pw'):$type,$name` to inspect a parameter's legacy numeric
subtype and subtype name. Without an explicit tree, VNMR searches CURRENT,
GLOBAL and SYSTEMGLOBAL in that order. `settype('parameter','pulse')`
changes the subtype in CURRENT or USERTREE while preserving the parameter's
value, limits, and basic real or string type. If a list reaches an
incompatible type, prior changes in the list are retained.

### MAGICAL macros

The Rust command line runs single commands or a sequence of MAGICAL statements.
Macro execution and `exists(...,'maclib')` share an ordered library search.
RustNMRJ reads the workstation user's enabled `persistence/appdir_<login>` or
`persistence/appdir` entries, including `USERDIR` paths, and adds the configured
VNMR installation. With no list it checks `vnmruser` or `~/vnmrsys` first.
The neighboring `maclib` of an open archive and the checkout's common library
are fallbacks. Macro frames have local `$1` arguments, `$#` for argument count,
`$##` for requested returns, arithmetic, conditionals, and loops. A macro can wait
for an archive or transform to finish before issuing its next command.
The shipped `rtppar` and `getppm` macros are covered by regression tests. Unported
commands, parameter writes, and syntax report a macro name and line. Existing
macros can mix supported and pending features.

### 2D processing

Open a `phase=1,2` experiment and use **Process → Transform 2D** or **Weight &
Transform 2D**. The `ft2da` and `wft2da` variants read the saved `f1coef`;
`ft2d` and `wft2d` accept explicit quadrature coefficients and `'ptype'` or
`'ntype'`. The graphics canvas displays positive and negative contours with
F2 and F1 calibrated separately. The two characters of `axis` select the
units for F2 and F1. For example, `axis='pd'` uses observe and decoupler ppm,
and `axis='hk'` uses Hz and kHz. `dconi` redisplays an existing spectrum with
the current frequency references and active scaling, without repeating the FFT. The F1 transform reads the saved `lpfft` or
`lparfft` method, forward or backward direction, fit window, filter length, and
extension settings. Use the usual VNMR parameter assignments to edit the recipe.
The shipped HSQC and zTOCSY archives run with their saved recipes. **F1 method**
can switch the session to a Fourier-only recipe.
After parameter-only recall, a successful 2D transform restores the acquired
FID's acquisition settings to CURRENT and retains the processing recipe.
`ft2d('nopars',…)` and `wft2d('nopars',…)` keep the recalled acquisition settings.
The transform records the resolved `fn` and `fn1` and clears the baseline tilt
and level.

The native path covers complete, phase-paired hypercomplex FIDs and
absolute-value COSY. It offers Fourier processing in F2, linear prediction
or Fourier processing in F1, exponential, sine-bell and Gaussian weighting,
first-point factors, zero-filling, and contours. F1 and F2 use their saved
`lsfid`, `phfid`, and `lsfrq` settings. Use `wft2da('t2dc','t1dc')` to enable
time-domain DC correction in both dimensions. As in the legacy 2D transform, F1 uses the first value of
arrayed LP parameters. Other indirect quadrature schemes, multidimensional
file writing, spline baseline correction, and higher dimensions remain pending.
Run `dc2d('f1')` or `dc2d('f2')` on a phase-sensitive spectrum to remove the linear
baseline along that dimension. This uses the current F1 and F2 phase settings.
Full
quadrature comparisons with OpenVnmrJ cover Fourier-only runs, both saved
forward-LP recipes, and backward and autoregressive HSQC runs.

### Dense 3D processing

Open a full phase-sensitive experiment and run `ft3d` in the VNMR command
line. The app writes a reduced VNMR `data/data1` volume to a new directory
under its local processed data directory and reports the path. Use
`ft3d('fg','/path/to/datadir3d')` to select the directory. Supply `'t1t2'`
or `'t2t1'` when the saved array does not specify the phase order. Saved
FIDs and an existing output file are preserved.

The dense Fourier path uses saved FID lengths, block scaling and coefficient
strings. It supports unweighted phased data with both indirect type signs
and zero filling without axis truncation. For a four-lane reference volume use
`rustnmrj --ft3d EXPERIMENT OUTPUT [t1t2|t2t1]`. The separate
`--make-3d-coef PROCPAR OUTPUT [t1t2|t2t1]` command generates the original
coefficient table. Run `getplane('xall')` to extract orthogonal planes
and signed skyline projections from the last reduced native volume. Choose
`'f1f2'`, `'f1f3'`, or `'f2f3'` for one plane family. The command also
accepts a volume directory and a separate output directory. It writes the
VNMR `extr` directory along with the processed parameter sidecar. Use
`rustnmrj --getplane INPUT OUTPUT [f1f2|f1f3|f2f3|xall]` for offline
extraction. The parity ledger tracks in-app plane selection, additional 3D
data layouts and processing options.

### Native INOVA acquisition

On macOS or Linux, choose **INOVA** under **Tools → Instrument Configuration**
and enter the console's IPv4 address. On a Linux host provisioned with setNIC,
a blank address uses the installed INOVA subnet. **Test console heartbeat**
checks the firmware connection. A running Expproc can own the experiment
channel, which the broker reports as occupied.

Set **VNMR installation** to the directory with the console's `conpar` and
`nuctables/lockfreqtab`. Set **VNMR globals** to the site's `global` parameter
file when it lives outside `~/vnmrsys/global`. Rust PSG reads those calibration
files directly. It requires no VNMR executables for supported sequences.

Open a `.par` parameter set or a compatible `.fid` experiment through **Open**
or `rt('path')`, then enter `go` or click **Acquire**. `rtp('path')` also
opens a `.par` parameter set. VNMR assignments such as
`nt=16`, `d1=1`, and `pw=7.5` apply to the next compilation. Acquired data
include the resulting parameter values. The source parameter file stays intact.
Use **Abort** or `aa` to stop the run. **Open Latest FID** retrieves completed data,
including FIDs saved before an abort or connection interruption. **Text Output**
shows compilation, communication progress, and the persistent log path.

The native compiler supports stock `s2pul` with saved `d1` or `d2` arrays,
absolute-value COSY, and custom hard and shaped pulses. The supported two-channel
digital AP-bus profile covers H1 observation, low-band C13 direct excitation
with H1 in standby, and Varian or Oxford VT setup. An acquisition with
`tin='y'` and active `temp` programs the firmware to wait for temperature
regulation using the saved `vtwait`. The compiler uses the saved pulse,
receiver and lock calibration. It enforces active channel-specific
`maxattench1` and `maxattench2` limits using the physical RF mapping, and
checks RF heating against the original probe model. Unsupported sequences
or configurations report an error before a console connection. Existing
compiled `.Code`, `.RTpars`, `procpar`, and any `.Tables` or `.RF` files can
also be submitted using **Select Compiled PSG Bundle** or `go('bundle directory')`.

Run `rustnmrj --inspect-inova-experiment EXPERIMENT VNMR_SYSTEM GLOBALS` to
compile offline, or `rustnmrj --inspect-inova-bundle DIRECTORY` to validate an
existing bundle. The tests compare the Rust compiler's A-code, real-time
parameters, and phase tables with the original OpenVnmrJ C PSG. The INOVA
simulator exercises compilation from the saved parameters, the three firmware
channels, program downloads, FID return, and abort acknowledgement.

The native transport supports one receiver, full-FID transfers, and fresh,
non-interleaved runs without host DSP decimation. It accepts ordinary
cumulative block-size updates and displays status frames during FID upload.
Resume acquisition, block-size clearing, automated sample changers and
physical-console qualification remain pending.

`rustnmrj --replay-inova-fid UPLOAD PROCPAR OUTPUT.fid` replays a captured FID
stream into a new archive without opening a connection. It publishes after
decoding the expected FIDs. Warning codes stay visible if a hard stop or
truncation interrupts replay. The first 32 upload warnings are reported
individually, with an additional count for a longer run.

### 400-MR and DDR

Select **400-MR / 400-MR DD2** or **DDR / VNMRS / DD2** and enter the IPv4
address assigned to the workstation's console-network interface. **Read DDS
console status** reports the firmware family, probe, lock, spin, temperature,
and detected failure stage. The equivalent CLI is
`rustnmrj --probe-dds HOST_INTERFACE_IPV4`. Native DDS uses domain 0 and the
firmware's existing monitor, controller-download, and FID-upload topics.

Set **VNMR directory** to the site installation containing `conpar` and
`nuctables/lockfreqtab`. Set **VNMR globals** to the site's saved VNMR
`global` file, open a parameter set or FID, and type `go`. Rust uses those
settings and the experiment's `procpar` to build startup, RF, receiver,
and scan records for all six controllers. A compiled `s2pul` calibration
bundle is no longer required. Plain `go` starts a fresh acquisition
when you open an archived FID. It resets its scan and FID counters
in the new acquisition's parameter copy.

- `s2pul` supports the two-pulse H1 sequence with editable carrier, coarse
  power, sweep width, sample count, delay, recovery, and scan settings.
- Stock H1 `COSY` and gradient-selected `gCOSY` support absolute-value
  acquisition at `phase=1`. On the verified 400-MR, 400-MR DD2 and DD2
  profiles this includes on- and off-carrier hard presaturation and the
  RF1-only WET block with installed shapes. The RF1 preflight checks site
  power limits, quantized attenuation, and a conservative thermal envelope
  across scans and FIDs. `DQCOSY`, `gDQCOSY`, and `NOESY` support paired `phase=1,2`
  with `array='phase'`. NOESY uses the saved mixing delay, rectangular
  gradients, and the installed RF shape for zero-quantum filtering.
  Rectangular `sspul` preparation uses the z-gradient when `PFGflg='y'`.
  Those 2D programs also support the Chempack CPMG preparation block.
  `gDQCOSY` uses the saved encode/decode gradients and both stabilization delays.
  `ROESY` supports States-TPPI, CW, TROESY and DANTE spin locks, and the
  rectangular gradient z-filter with shaped flipback. The compiler
  limits the spin-lock window to 10% of the combined spin-lock and
  relaxation intervals. TOCSY and zTOCSY use the saved MLEV17c, MLEV17,
  DIPSI-2, or DIPSI-3 train. TOCSY supports the gradient z-filter with
  shaped flipback, and zTOCSY uses both zero-quantum filter waveforms.
  TOCSY, zTOCSY, and ROESY also support hard relaxation presaturation
  at the saved saturation frequency and power.
  H1/C13 `HSQC`, `gHSQC`, `HMQC`, and `gHMQC` support paired phases,
  TANGO preparation, and programmable C13 decoupling during acquisition.
  Phase-sensitive `HSQC` and `HMQC` also support BIRD preparation.
  `gHSQCAD` uses the site adiabatic waveform pair, saved transfer power,
  and the optional multiplicity-editing waveform.
  `gHMBC` supports the saved J filter, S6 composite pulse, paired phases,
  gradient selection, and status-C acquisition decoupling. `gHMBCAD`
  also uses the saved adiabatic waveforms and their coarse and fine RF settings.
  The correlation sequences, NOESY, ROESY, TOCSY, and zTOCSY support
  four-pulse WET solvent suppression. With `c13wet='y'`, RF2 uses the
  saved C13 carrier, power, and waveform during each selective RF1 pulse.
  NOESY uses the
  saved relaxation and mixing placement flags for WET and hard
  presaturation. Shaped presaturation and shaped or rotor-synchronized
  gradients remain pending.
  `HOMO2DJ` and `HETERO2DJ` use absolute-value acquisition. The latter
  uses the saved RF1 refocusing shape and a centered carbon pulse.
  After `ft2d` or `wft2d`, use `rotate` (45° by default) and `foldj`
  for J-resolved spectra. Use `wft2da` to apply the saved F1 coefficients.
- Custom `pulsesequence()` uses the saved `seqfil` and the configured
  installation or user `psglib` and `shapelib` directories. Supported
  scalar-only programs compile directly in Rust. Other C sources use
  Zig or a WebAssembly-capable Clang with `wasm-ld`. Packaged builds
  can include Zig beside the app. Set
  `RUSTNMRJ_PSG_CC` to an absolute compiler path when using a custom
  installation. The compiler runs when you type `go` and uses the
  installed source and its local headers.
- The C runtime supports functions, macros, arrays, structs and string
  parameters as well as VNMR delays, hard and named shaped observe pulses,
  coarse and fine observe and decoupler power, C13 `decrgpulse`,
  `decshaped_pulse`, and `simpulse` and `simshaped_pulse` with H1
  observe. The simultaneous shaped call centers RF1 and RF2 waveforms
  from the site shape library. The C runtime supports
  `zgradpulse` and `rgradient('z',...)`, carrier changes with
  `obsoffset` and `decoffset`, and amplifier control with `obsblank`,
  `obsunblank`, `decblank`, and `decunblank`. Carrier changes require idle
  RF and the saved carriers must be restored before acquisition.
  Solidspack `_obsdoffset` and `_decdoffset` also support bounded CW
  carrier hops and match the original settling delay and suppression
  of retunes during a programmed decoupling interval.
  `getfslg`, `getpmlgxmx`, `getdumboxmx`, and `getsamn` generate
  phase-coherent multipulse trains for either calibrated RF channel.
  `getlg` and `getpul` generate the original phase-coherent Lee–Goldburg
  and single-pulse waveform modules.
  `getpmlg` and `getdumbo` preserve the original single-supercycle
  variants and the plain DUMBO timing grid.
  `getpostc6`, `getpostc7`, and `getspc5` preserve recoupling pulse
  durations and the original supercycle phase order.
  `getpboxpulse` and `update_PBOXPULSE` generate r-SNOB RF waveforms
  from saved settings. Custom single, paired, and three-channel Pbox
  calls use the original path for a two-transmitter console.
  `update_mpseq` preserves the requested repeat count, phase, and supercycle.
  `getpulse` and `update_shape` generate constant-amplitude offset pulses
  and carry phase between waveform segments.
  Custom `getdfspulse` and `getsfspulse` generate `dfsX`, `dfspX`, and
  `sfsX` sweeps for `_shape` on either RF channel. The supported form
  uses default generation arguments and default gating presets.
  Custom `getmpdec` supports `hdec1H`, `hdec2H`, and `hdec3H` with
  saved FSLG, PMLG, SAM, TPPM, or SPINAL settings.
  `getinept` and the INEPT playback functions preserve the centered
  two-channel transfers, optional refocusing, and homonuclear decoupling
  with or without the short magic-angle pulses.
  `gethmqc` and `_hmqc` preserve the two-channel HMQC transfer for
  1D and paired States 2D experiments.
  `getcpmg` and `_cpmg` use the DDR ADC clock for windowed observe-channel
  CPMG acquisition, with saved echo timing and decoupling settings.
  `getidref`, `_idref`, and `adj_dseq` preserve the rotor-synchronized
  refocusing gap and the original decoupler stop and restart gate order.
  Custom MREV8, BR24, XX, XMX, SWWHH4, and HSSMALL retain their original phase cycles
  and windowed DDR sampling inside the hardware loop.
  `getwpmlg` and `_wpmlg` also preserve the nested fine-phase loop and
  both winding directions of saved windowed PMLG settings.
  Custom windowed and tilted DUMBO keep the original phase table and
  receiver windows, including the tilt pulses. `getwdumbogen` uses saved
  Fourier coefficients and supports the original 1,024-entry supercycle.
  `gettoss4` and `gettoss5` preserve rotor-timed sideband suppression,
  including the TOSS5 fine-phase tables.
  Saved 1D custom pulse arrays support independent and jointly arrayed
  parameters and use one calibrated RF and receiver configuration per run.
  Supported real-time instructions include table and receiver phase
  assignment, bounded writes to 32-bit tables with `putelem`, zero-run counting
  with `getTabSkip`, and table arithmetic with `tsadd`, `ttadd` and their subtraction,
  multiplication and division variants, integer phase arithmetic, and
  `initval`. `loadtable` reads the site or user `tablib`, expands both VNMR
  repetition forms and retains DIVN metadata. Auto-increment tables can
  drive RF phases directly. The compiler bounds the number of reads over all
  transients and enclosing hardware loops before emitting the table.
  `txphase`, `decphase`, and single-channel hard and shaped
  pulses accept table references. `simpulse` and `simshaped_pulse` also
  accept independent phase tables for both RF channels. `obsstepsize` and `decstepsize` set the
  fine phase increment for `xmtrphase` and `dcplrphase`.
  `ifzero`, `ifmod2zero`, `elsenz`, and
  `endif` run on the firmware. Branches must start and finish with RF and
  gradients idle. Firmware `loop`, `rlloop`, and `starthardloop` use
  bounded runtime counts. Loops running concurrently with programmed RF require at least
  one iteration on every scan. Explicit `startacq`, `acquire`, and
  `endacq` can collect the saved sample count over contiguous segments
  at the saved sweep width. `obsprgon`, `decprgon`, `spinlock`, and
  `decspinlock` use the installed DEC waveform and saved RF settings.
  RF2 acquisition decoupling supports `dm='nny'` or `dm='nns'` with a
  supported `dmm` and the saved `dmf` and `dres`.
  A saved paired 2D experiment runs its C pulse sequence for
  each indirect delay and phase value. The module has an instruction
  budget, constrained memory, and no filesystem or network imports.
  Its PSG calls go through Rust validation and firmware record generation.
  `solidstandard.h` provides `getdseq`, `_dseqon`, and `_dseqoff`
  for saved Solidspack waveforms. The Rust compiler generates the patterns
  for TPPM, SPINAL, SPINAL-2, WALTZ, and PARIS on RF1 or RF2. On the
  validated `123` route, custom C RF3 DSEQ readout supports TPPM CW and
  shaped SPINAL over one explicit full-FID receiver window.
  The original custom C `onepuldec2` uses both decouplers on this route.
  Its first-element `putCmd` channel labels are stored in the acquired
  parameter archive alongside the original record metadata. An RF amplitude
  of zero leaves the channel idle. An explicitly timed sequence can open and
  close the receiver without a status block.
  `rotorsync` uses the console rotor-trigger opcode with bounded runtime
  counts, the saved `srate`, and a MAS spinner configured in VNMR globals.
  `xgate` waits for an external trigger count on the VARDDS profile.
  Trigger waits require idle RF and gradients. `rcvron` and `rcvroff`
  switch the receiver and observe amplifier. `sp1on` through `sp6on`
  and their off commands control the RF spare lines. `statusdelay`
  applies the saved status transition and then waits for the requested delay.
  `Pbox_psg.h` loads saved RF and DEC waveform headers through `getRsh`
  and `getDsh`, with Pbox shaped-pulse and DEC playback helpers using
  the saved waveforms and calibration. Custom sequences can also read
  optional parameters, CURRENT activation flags, and saved numeric arrays
  through `getvalnwarn`, `getstrnwarn`, `var_active`, and `getarray`.
  Solidspack C scripts can allocate phase tables and real-time variables
  with `settablename` and `setvvarname`, initialize a fine phase with
  `initphase`, and read `ix`, `phase1`, `d2_index`, and `ni` during
  saved 2D acquisition.
  `getcp` and `_cp_` support saved constant, linear, and tangent
  cross-polarization settings on RF1 and RF2.
  `vdelay` uses bounded real-time registers for idle-controller timing.
  The legacy `decpulse`, `shapedpulse`, `decshapedpulse` and
  `simshapedpulse` spellings use the same calibrated paths as their
  explicit forms. On 400-MR, `F_initval` emits the original forced
  register write with legacy rounding and clipping. It accepts writable
  real-time registers outside hardware loops and runtime branches.
  The C runtime also provides `strcmp`, `strcpy`, and `strlen`.
  Custom programs can observe H1 or use C13 and supported quadrupolar
  nuclei on RF1 with H1 on RF2. The solids mapping supports RF2 pulses and
  programmable proton decoupling. Include `soliddutycycle.h` to calculate
  and enforce the sequence's RF duty limit before controller download.
  A custom sequence can use `rcvroff` and `rcvron` around an RF1 pulse
  between finite `acquire` windows in one explicit acquisition.
  On the unpaired RF1/RF2/RF3 `123` route with one DDR, plain `go`
  also supports one contiguous `startacq` → `acquire` → `endacq` window
  for the full saved FID. Use explicit RF3 CW or WALTZ-16 control
  with status-driven decoupling disabled. RF3 thermal checks include the
  calibrated receiver settling and the whole acquisition window.
  Saved States experiments with `phase=1,2` and `array='phase'`
  preserve the initial `d2`, `sw1`, and acquisition order. Each
  indirect increment contains phase 1 followed by phase 2.
  After an abort, `ft2d` requires a complete set of phase pairs.
  Custom C PSG can nest fixed-count receiver loops after the first
  sample window. Each loop restores its receiver and RF gate state
  and stays within the saved sample count.
  Custom `vobspwrf` and `vdecpwrf` accept table-driven fine RF power
  on both channels when every register value stays in the calibrated
  0–4095 range. The 400-MR uses its factory step coefficient, as NVPSG
  does for this console profile.
  After the first sampling window, a fixed positive firmware loop can repeat
  receiver windows and refocusing pulses. The compiler checks the total
  saved sample count and the receiver gate at each loop boundary. The saved
  `np` and `sw` still determine the required samples and dwell.
  The three-transmitter 400-MR site also compiles `dcptan` with constant
  on-carrier HY and YX contacts, preserving the saved RF2 CW irradiation
  during YX transfer and the selected acquisition decoupling.

- Stock carbon `onepul`, `onepuldpth`, `hahnecho1d`, `ssecho1d`,
  `tancpx`, `tancpxecho`, and `tancpxhahnecho` support proton TPPM and
  SPINAL. The cross-polarization sequences
  support constant, linear, and tangent on-resonance contact, with
  contact power, ramp direction, width, and duration from the saved
  experiment. Solid-state `exsy2d` supports States phase pairing,
  TPPM or SPINAL during F1 evolution and acquisition, and optional
  proton irradiation during mixing. `wisetancp2d` supports proton
  wideline evolution, States phase pairing, the saved proton mixing delay
  and carbon CP readout with TPPM or SPINAL. `wiselgcp2d` adds the saved
  carbon decoupling during F1 and the proton tilt before the offset contact.
  `tancp2drad` uses the saved rotor rate to quantize the RAD mixing
  interval. `jmascaco2d` and `jmascacoipap2d` use the saved constant-time
  refocusing and the two decoupling settings, including the anti-phase
  variant that carries mixing decoupling into acquisition.
  `babainad2d`, `c7inad2d`, `r14inad2d`, `sc14inad2d`, and `spc5inad2d`
  use the saved pulse amplitudes, offsets, repeat counts, and rotor timing
  for double-quantum recoupling. `tancp2dspc5` uses the same SPC5 pulse block
  after cross-polarization.
  `super2d` uses the saved SUPER waveform during F1 and its rotor-delay
  table and TOSS4 train during readout.
  `tancp1dfprfdr` and `tancp1dptrfdr` use the saved finite-pulse RFDR
  and constant-time PiThirds mixing settings after cross-polarization.
  `presto1cp`, `presto2cp`, and `presto3cp` use the saved R18
  blocks and observe-pulse timing. PRESTO2 supports CW or disabled
  acquisition decoupling. The original compiler rejects a second start
  of programmed decoupling in PRESTO2.
  `dipshftr12dfs` and `dipshftsr4dfs` use the saved DFS excitation,
  R12 or SR4 F1 waveform, and spin echo before sampling.
  `xx` and `xmx` use the saved receiver recovery and windowed
  sampling settings with the native hardware loop.
  `br24` and `mrev8` use their saved 24-pulse and eight-pulse
  phase cycles with the same raw receiver timing.
  `br24q`, `mrev8q`, and `swwhh4` preserve the real-time preparation
  pulse widths and the saved acquisition windows.
  `hssmall` preserves the eight-pulse small-angle diagnostic and the
  signed phase offsets used during windowed acquisition.
  `pisema2d` preserves the two simultaneous FSLG spinlocks, the
  proton tilt, and programmed or continuous-wave decoupling during readout.
  `pisematest1` and `pisematest2` preserve the original calibration
  phase tables and optional CW gating on the opposite channel.
  `sammy2d` preserves the paired magic-sandwich spinlocks, including
  phase offsets, proton gate windows, and the saved repeat counts.
  `sammymstlk2d` also preserves three-step MOIST transfer, optional proton
  prelock and compensation, and acquisition carrier restoration. Later
  elements retain the original compiler’s zero-duration SAMMY interval
  when it reuses a generated waveform.
  `masapt1d` preserves both pulse-width orders for the paired refocusing
  pulses, the two FSLG windows, and zero-length windows from saved settings.
  `lgfmcp1d` uses the saved sinusoidal FM and Lee–Goldburg spinlocks
  with an optional proton tilt. The native compiler initializes the
  SFM waveform element that the original source leaves unset.
  `moistlkcp` uses the same three-stage transfer and optional proton
  prelock as the SAMMY variant. It explicitly ends readout decoupling
  before restoring the saved carrier and final RF gate state.
  `ssecho1dhdec` supports the proton Hahn echo with saved FSLG,
  PMLG, SAM, TPPM, or SPINAL homonuclear decoupling and the
  disabled-program setting.
  `onepulhs` generates the default r-SNOB shape using the saved
  pulse width, offset, phase, and calibrated coarse and fine power settings.
  `onepulref` and `tancpxref` use the same native waveform for
  rotor-centered refocusing and preserve the mixing and acquisition
  decoupling settings. `shapedtwopul1d` preserves both saved shapes
  and the original settling-time correction for d2 arrays.
  `jmascacosh2d` combines the saved r-SNOB offsets, phases, and levels for
  dual-band refocusing and preserves the constant-time evolution and
  mixing-to-readout decoupling transition.
  `r2inv1d` generates the selective inversion waveform and supports
  saved rotor-synchronized mixing arrays and zero-mix calibration settings.
  `repdfs` repeats the double-frequency sweep and stores all `nf` traces
  per FID block. The receiver accepts separate or grouped `nfmod` uploads
  and keeps complete blocks when acquisition is aborted.
  `qcpmgsh1d` generates saved r-SNOB, WURST-180, and WURST2i
  refocusing waveforms with the original CPMG timing and receiver windows.
  `seac71d` preserves the scan-alternated Gaussian inversion, the SEAC7
  recoupling train, and the saved cross-polarization and decoupling settings.
  `tancpxhdec` supports States-TPPI correlation with the saved carbon
  decoupling or inversion modes, proton homonuclear decoupling, and
  constant-time balancing after acquisition. The proton TPPM and SPINAL
  reference captures use the corrected width-array index from the Hahn-echo oracle.
  `tancpxhdeccpmg` adds the saved flipback, Hahn-echo, and optional
  windowed CPMG readout while retaining States-TPPI phase cycling.
  `hh2dhdec` uses the original proton-detected States-TPPI phase cycling,
  optional FSLG, PMLG, SAM, TPPM, or SPINAL homonuclear evolution, and the
  saved Z-filter and acquisition decoupling settings.
  `mashmqc2d` preserves the MAS HMQC phase cycles and FSLG evolution,
  including the carbon refocusing pulse and cross-polarization ramp.
  `mashsqc2d` preserves the three carbon–proton pulse alignments and
  optional carbon refocusing. The offset HETCOR variants retain the
  original tilt phases and FSLG, PMLG, DUMBO, or SAM evolution.
  `idHetcor` and `idInept` retain the proton-detected transfer,
  rotary resonance, and optional refocusing and decoupling.
  `codex1d` uses the existing external gates and firmware phase loops,
  including arrayed exchange delays.
  `tunerp` and `phtran` preserve both calibrated RF mappings in
  simulation. `phtran` reads `phtran.RF` from the site shape library.
  `wdumbo1d` and `wdumbot1d` use the original nested 64-step RF phase
  loop and raw receiver windows, including the two tilt pulses in
  `wdumbot1d`.
  `wdumboxmx1d`, `wdumbogen1d`, `wpmlg1d`, and `wpmlgxmx1d` preserve
  the saved Fourier coefficients, phase-ramp direction, and optional
  phase supercycles used in windowed detection.
  `wpmlg2d` also preserves the F1 PMLG waveform, States phase pairing,
  and rotor-rounded mixing delay, then uses F2 windowed PMLG readout.
  `c7inadwpmlg2d` uses the two POST-C7 pulse trains and F1 PMLG
  evolution with offset phase correction and States quadrature,
  followed by the same F2 receiver loop.
  `c7inadwdumbot2d` and `c7inadwdumbogen2d` use the same C7 transfer
  with a saved Z filter and tilted or Fourier-generated DUMBO
  readout, including the saved optional Fourier supercycle.
  `wpmlgxmx1d1` plays the PMLG waveform between receiver windows and
  advances the original XMX and offset phase increments.
  `wsam1d` uses the saved SAM rotor-cycle count and RF level to
  generate the phase and amplitude tables inside the receiver loop.
  `tancpxidref` applies interrupted decoupling around the saved
  carbon refocusing pulse, including programmed TPPM, continuous
  proton RF, and zero decoupler amplitude.
  `onepuldec2` and `tancpxdec2` preserve the original two-RF
  400-MR behavior with the first decoupler, including programmed and
  continuous-wave operation.
  `tancpxt1` uses the two
  carbon pulses and the saved recovery delay or `d2` array for CP inversion
  recovery. `twopul` and `tancpht1` use the saved delay array for direct
  carbon and proton CP inversion recovery respectively. `satrec1d` uses
  the saved on-resonance saturation train and recovery delay array.
  `hetcortancp2d` uses the saved proton FSLG settings, States phases,
  and H-to-C contact. `hetcorlgcp2d` adds the carbon refocusing pulse
  within proton FSLG evolution and supports saved contact offsets.
  `cpinad2d` uses the saved refocused carbon pulse pairs and
  TPPM or SPINAL during mixing and acquisition.
  `onepulcpm` and `tancpxcpm` support off, CW, and cosine
  phase-modulated proton decoupling. `tancpxedit` uses the saved
  proton–carbon depolarization and repolarization intervals and RF powers.
  `onepult1rho` uses the saved `tlock` value or array,
  with TPPM or SPINAL during the spin lock and acquisition. `tancpxt1rho`
  applies a carbon spin lock and proton CW after CP. `tancpht1rho` applies
  a proton spin lock before CP. Both use the saved `tlock` value or array.
  `tancpxfslg` uses proton FSLG through receiver recovery and sampling.
  `tancpxblew`, `tancpxdumbo`, `tancpxpmlg`, and `tancpxpips` use the
  saved proton decoupling waveforms during sampling. PIPS uses the saved
  rotor rate and can acquire with the pulse train off.
  `tancpxflip` applies the saved carbon flipback pulse under proton decoupling.
  `onepulHrr`
  quantizes the rotary-resonance intervals at the saved MAS rate and
  archives the duration as `tHrrret`.
  `onepultoss` and `tancpxtoss` use the saved MAS rate and
  TOSS4 phase cycle for sideband suppression. `tancpxtoss5` uses five
  pulses timed to the saved MAS rate and the original cogwheel phase cycle.
  The 3Q, 5Q, 7Q, and 9Q MQMAS and STMAS pulse programs use the saved
  quadrupolar nucleus, RF calibration, phase tables, and F1 timing. These
  include DFS, FAM, zero-filter, and single and split spin-echo variants.
  The 1D `onepuldfs`, `onepulsfs`, and `hahnechodfs1d` programs use
  the saved frequency sweeps and excitation or Hahn echo settings.
  `qcpmg1d`, `cpcpmg1d`, and `tancpechocpmg1d` run the saved
  windowed CPMG train. The 400-MR keeps one FID open while cycling the
  receiver gates for the refocusing pulses. `phasetest` runs the original
  back-to-back phase check. `spsmall` uses the saved fractional observe
  phase and the original phase register. `lgcp` uses the saved H-to-X
  contact offset and optional proton tilt pulse. `lgcp2d` uses the saved
  RF1/RF2 carrier offsets and the indirect contact-time schedule.
  `rotorsynctest` requires
  an MAS global configuration and waits for the rotor and external timing
  inputs with transmit gates off. `trapdor1d`
  uses the saved RF2 irradiation window and supports the original carbon
  observe mapping and H1 observe with a quadrupolar nucleus on RF2.
  `grad_rec`, `grad_profile`, and `onepulhspl` use the saved z-gradient
  level, recovery, and acquisition timings with the calibrated low-power
  PFG. The gradient profile checks the original 10 ms acquisition limit.
  RF2 supports CW, TPPM, SPINAL, SPINAL-2, WALTZ, and PARIS when selected
  by the saved `Hseq`. Use `wft2da` for paired quadrature or
  `wft2d(1,0,0,1)` with a saved `phase=0` whole echo. The `mqf1shear`,
  `mqf1shear5`, `mqf1shear7`, `mqf1shear9`, and `stf1ref` commands
  update the processing settings for spectral shearing and referencing.
  The compiler checks RF amplitude and the 10% duty-cycle limit, including
  the TOSS decoupling window and the EXSY proton mixing interval when that
  RF gate is on.

For `go`, RustNMRJ reads the firmware console ID before compiling, as
OpenVnmrJ does. The original VNMRS and 400-MR use VARDDS attenuator
codes. DD2 and 400-MR DD2 use the iCAT half-dB table. Native `s2pul`, `COSY`, `onepul`, and `tancpx`
are verified for all four IDs with the two-transmitter, 400 MHz,
single-receiver site configuration. VNMRS and the original 400-MR share
the native VARDDS sequence compiler for this topology. On both iCAT DD2
variants, plain `go` also supports `exsy2d`, `mqmas3qdfsspltse2d`, `stmas2d`,
`gDQCOSY`, `NOESY`, `ROESY`, `TOCSY`, `zTOCSY`, `gHSQC`, `gHSQCAD`,
`gHMBC`, `HMQC`, `HOMO2DJ`, and `HETERO2DJ`, plus `DQCOSY`, `gCOSY`,
`HSQC`, `gHMQC`, and `gHMBCAD`. Native iCAT solids also include
`onepuldpth`, `hahnecho1d`, `ssecho1d`, `onepultoss`, `tancpxecho`, and
`twopul`. Supported custom C PSG also
compiles on iCAT from saved parameters. The compiler uses the original
programmable fine-power step on iCAT and the fixed step on VARDDS. The
workstation prepares the C module before discovery and uses the firmware
console ID when generating and validating controller records.

Use `rustnmrj --inspect-mr-site EXPERIMENT VNMR_DIRECTORY VNMR_GLOBALS [CONSOLE_ID]`
or `--inspect-ddr-site` to compile offline. The commands default to console
IDs 1 and 0 respectively. Use ID 2 for DD2 and ID 3 for 400-MR DD2.
The 400-MR VARDDS compiler has original NVPSG reference fixtures for all 162 stock Solidspack sequence names across the tested VARDDS configurations.
`pboxonepul` generates its r-SNOB waveforms from saved settings on the
two-transmitter profile and the `123` three-transmitter VARDDS site with one
DDR receiver. The three-transmitter comparison covers unequal waveform
durations, signed RF3 offsets, a saved RF3 offset array and RF2 TPPM, CW or
inactive readout. Each transmitter is checked against its site RF limits.
The stock 400-MR has two RF transmitters and a separate lock channel. See the
[Agilent 400-MR specifications](https://www.agilent.com/library/applications/0199933800b.pdf#page=30)
and [Agilent 400-MR DD2 data sheet](https://www.manuallib.com/download/pdf11/AGILENT-400-MR-DD2-MAGNETIC-RESONANCE-SYSTEM-DATA-SHEET.PDF#page=2).
The separate three-transmitter simulator site uses `rfchannel=123`, with
C13 on RF1, H1 on RF2, N15 on RF3, and one DDR receiver. Plain `go` compiles
`trapdorycpx` for that site with on-carrier constant cross-polarization and
RF2 CW, TPPM, SPINAL, or zero-amplitude decoupling. Original controller
records cover active and inactive RF3 and an array of RF3 amplitudes. The
simulator runs completion and firmware-confirmed abort. Preflight bounds
coarse power and peak-weighted thermal exposure on each transmitter and
checks the discovered controller set again before start. The site fixture
uses synthetic calibration values for testing.

On the same `123` single-receiver site, custom C PSG can use
`dec2power`, `dec2pwrf`, `dec2phase`, `dec2blank`, `dec2unblank`,
`dec2on`, `dec2off`, and sequential `dec2rgpulse`. Power settings,
phase tables, RF3 activity and the scan duration match original active,
idle and saved-width array cases. The preflight checks actual emitted
relaxation and per-transmitter power and heat across transients and FIDs.
The custom RF3 path requires inactive status decoupling for every saved
element and currently accepts sequential hard pulses and explicit gates.

`onepuldec2` and `tancpxdec2` also compile for this three-transmitter site.
H and Y use independent TPPM, SPINAL, CW, or zero-amplitude readout windows.
`decorcptan2d` uses its saved F1 timing and States phases, on-carrier constant
RF3-to-RF1 contact, and independently timed H and Y decoupling. The original
NVPSG captures cover simultaneous programmed decouplers and one inactive
channel. The preflight checks RF3 even when RF2 decoupling is off.

The paired 400-MR site uses `rfchannel='132'` and `rcvrs='yy'`. Plain
`go` compiles `onepulxyr` with a scalar `aX90` or a bounded `aX90`
array. The original captures include unequal receiver gains and timing
corrections, RF2 decoupling on or off, and zero X pulse width. Simulator
tests preserve original receiver order and retain only complete pairs on
abort.

Native `redor1onepul`, `redor1tancp`, `redor2onepul` and
`redor2tancp` preserve the single-FID or saved toggle workflow on the
three-transmitter site. REDOR2 also supports a bounded `nYxy8,onYxy8`
sweep. The original comparisons include CW or zero-amplitude mixing and
the reference scan with RF3 irradiation off. Pulse overlap and unsafe
duty settings fail in preflight.

The three-transmitter site also compiles the four X/Y INEPT variants
`ineptxyonepul`, `ineptxyrefonepul`, `ineptxytancp` and
`ineptxyreftancp`. The comparisons cover equal and unequal paired pulse
widths, refocusing and CW or off mixing. The CP saves use a constant
on-carrier HY contact.

The paired site also supports `tancpxyr` with constant on-carrier HX and
Y contacts, CW or programmed proton readout, and saved amplitude arrays.
`jmasnca2d` and `jmasnco2d` support States phase pairing, constant HY CP,
and equal-duration hard and r-SNOB refocusing. `fsredor` supports the
calibrated RF1/RF3 centered shaped train, including unequal widths and
signed offsets, with CW or inactive mixing. The preflight accounts for
the per-channel quantized waveform duration.

The two-receiver `hetcorlgcp2dxyr` path preserves the original `132`
routing, paired receiver phase order, and first-increment FSLG waveform
for positive initial FSLG duration and constant on-carrier contacts.
The constant-contact `dcp2tan3drad`, `dcptan3drad`, and `dcptan3dspc5`
paths cross-check the 3D array schedule, RF levels, pulse timing, and
waveform payloads against original records. The parity ledger tracks other
saved array and contact modes and the remaining 3D processing options.
Measured amplifier corrections and additional controller or accessory
configurations need further validation.

For simulator runs, `go('bundle directory')` accepts the original
`.init.InitAcqObject`, per-controller `.init.*`, `.ps.*`, and optional
`.pat.*` files alongside `procpar`. The controller set must match discovery.
The prepared experiment uses fresh, non-interleaved acquisition. A VARDDS
400-MR `onepulxyr` bundle with `rfchannel='132'` and `rcvrs='yy'` exercises
two receiver streams in the simulator. Its archive stores DDR1 and DDR2
blocks for each acquisition cycle. Abort retains complete pairs. The tested
profile fits the original 64-upload receiver window, counting block-size
updates as well as final FIDs. The transfer fills the firmware parser's initial window before
starting and streams additional A-codes when controllers report free buffers. Use
`rustnmrj --inspect-ddr-bundle DIRECTORY` for offline validation. `aa` waits for a terminal
firmware packet and retains complete FIDs. The desktop displays the native
status and writes download and receiver diagnostics to the acquisition log.
The RTPS simulator compares all six controller payloads and the custom
observe, contact-ramp, and solids decoupler waveforms with original NVPSG
output. It tests
cancellation during transfer before starting firmware execution and the
firmware's controller-tagged abort acknowledgement during COSY and DQCOSY.
An abort after the first FID retains that FID. A 70-element COSY run exercises
A-code streaming through repeated firmware buffer grants and tests abort while
the transfer is still in progress. Complete COSY and DQCOSY runs test native
2D processing. Acquisition writes require loopback.

### Mercury-VX and Mercuryplus

The Mercury-VX / Mercuryplus profile uses the original firmware TCP broker. On the verified 300 MHz analog profile, the saved carrier frequencies select the high and low RF paths. Acquisition stores four-byte integer samples while retaining the original saved `dp` value in `procpar`.
Set **VNMR installation** to the site directory containing `conpar` and
**VNMR globals** to the site's `global` file. Use **Test console heartbeat**
to verify the broker connection. Open a calibrated `s2pul` or absolute-value
`COSY` and enter `go` on the supported 300 MHz, two-channel analog site with a
single receiver. Both sequences support H1 and direct C13 excitation. COSY
reconstructs the saved `d2` axis from its first delay, `ni`, and `sw1`, and
applies the original TPPI phase on each increment. The native COSY path
supports the normal two-pulse experiment. Its optional preparation and
solvent suppression are still pending.
Mercury archives the 32-bit samples selected by its firmware. The compiler uses
the saved RF power, carrier and pulse timings, receiver gain, and lock
settings. Use `aa` to abort.

`rustnmrj --inspect-mercury-experiment EXPERIMENT VNMR_SYSTEM GLOBALS`
compiles the saved parameters offline. The simulator compares the original
KPSG A-code, phase tables, and real-time parameters and checks FIDs and abort.
Use `go('bundle directory')` or **Select Compiled PSG Bundle** for other
Mercury-VX / Mercuryplus experiments with compatible `.Code`, `.RTpars`,
`procpar`, and optional `.Tables` and `.RF` files.
`rustnmrj --inspect-mercury-bundle DIRECTORY` validates a bundle offline.
For first-generation Mercury systems, compile a saved single-FID `s2pul`
experiment offline and inspect its instruction count, receiver settings,
and queue estimate.

```sh
rustnmrj --inspect-mercury-acqproc-experiment EXPERIMENT VNMR_SYSTEM GLOBALS
```

The inspection command reads the saved parameters and site calibration
locally. First-generation Mercury acquisition, FID return, and abort still
require a native transport.

### Workstation setup log

In **Tools → Instrument Configuration**, select **Check workstation** to
validate the settings currently shown. The report identifies missing site
files, console and revision evidence, and whether the configured DDS
address can bind locally. The displayed log path contains the same report.

```sh
rustnmrj --check-setup /vnmr
```

Omit the installation path to check your saved profile. The setup check uses
local files and local socket binding. The separate console status controls
probe communication when a console is available.

### Hardware qualification

Native `go`, `aa`, and hardware writes are exercised with simulators on a
loopback address. Physical console queries are available for connection and
status diagnostics. The native paths have yet to be qualified against a
physical console and probe. Compare against the site's original VNMR run
before enabling hardware writes, including the RF channel mapping, calibrated
power, pulse timing, decoupling duty cycle, and RF shutdown on abort.
[Agilent VnmrJ pulse-programming reference](https://www.agilent.com/Library/usermanuals/Public/0199937900a.pdf#page=73)

## Test the Linux reference acquisition adapter

The reference adapter is a development and validation build. Launch it with
`cargo run --locked --features reference-runtime` when comparing live workflows
with the installed OpenVnmrJ runtime.

Use the OpenVnmrJ installation for the console family already installed on the
instrument. RustNMRJ calls that installation's `setacq`, `Expproc`,
`Vnmrbg`, and pulse-sequence programs. The OpenVnmrJ build in this checkout
includes the Ubuntu compatibility and acquisition logging changes.

1. Start RustNMRJ as your normal workstation user. Under **Tools → Instrument Configuration**, select
   Mercury or DDR for the reference path, enter the installed VNMR path (normally `/vnmr`),
   and save the profile. **Load installed settings** can fill those fields on an
   existing acquisition host. The interface and address fields can be left blank to
   use the values recorded by OpenVnmrJ. Filled fields are checked against the
   installed network settings.
2. On a new workstation, run `cargo run --locked --features reference-runtime -- --provision` from a
   terminal for the existing interactive console setup in host-only mode. Admin permissions are
   required for this Linux host setup. Set up the physically connected console
   interface when asked.
3. Check the workstation and start communications if required. On the
   **Acquire** tab, select a `procpar` for a known calibrated experiment,
   submit it through VNMR, and check the command output and instrument state.
   **Open Latest FID** reads the data file when the acquisition
   runtime writes one.

RustNMRJ stores a profile per OS login and creates its own VNMR user workspace
from the installed template. It has no RustNMRJ account administrator or
liquids/solids persona assignment. Commands still run with the operator's OS
credentials, and the native runtime still applies its existing access and
instrument policies. Each submitted experiment uses its own VNMR experiment
directory. The command transcript includes the directory and log path.

## Verification boundary

The archived-data workflow can be verified without a console.
`cargo run --locked --features reference-runtime -- --check-engine /vnmr` checks that the existing
processing engine runs a file-writing command in a temporary user workspace. A readable
`acqinfo2` and live Expproc PID establish local IPC only. A background
`Vnmrbg` exit does not prove that an acquisition started or completed.
Qualify the live bridge on the actual workstation and console with the
site's known liquid and solid-state reference experiments, including abort and
data recovery, before routine use.

The migration still needs the full VNMR command and pulse-sequence libraries,
the remaining C PSG API and pulse sequences, broader native DDR compilation,
broader native Mercury compilation, automated sample handling, additional board configurations,
and qualification on a physical instrument.

[Repository component map and migration checkpoints](COMPONENTS.md)

[Offline parity ledger and physical qualification](PARITY.md)

## Compatibility and replacement criteria

Keep the VNMR command vocabulary, archived data, and normal operator workflow
as acceptance criteria. Each native processing command needs numerical
comparison with the reference engine. Existing macros need a language
compatibility suite before the old interpreter can be retired. A new native
console service must pass the same protocol, state, sequencing, and
instrument tests on each supported console with its existing firmware.
The finished workstation should require no Java runtime or OpenVnmrJ
executables.


### 400-MR and DDR console controls

The DDS profiles use the original monitor commands for lock, shims, spinner
speed, and variable temperature. Use `readhw('spin','spinset','temp','vt')`
to distinguish measured values from requested targets. RustNMRJ checks
the configured limits before applying `sethw('spin',20)` and uses the
saved `temp` limits and `vtc` when applying `sethw('temp',25)` or
`sethw('vt','off')`. Commands can confirm the firmware's setpoint or return
immediately with the existing `'nowait'` option. Simulator verification
checks the original XPARSER words and the reply from the same console. Confirmed
`lockpower`, `lockgain`, `lockphase`, and `z0` carry into the next native `go`.
DDS lock power is limited to 63 dB. INOVA uses its firmware limit of 68 dB.
Manual `eject`, `insert`, and `sethw('eject','xoff')` require the site
`conpar` to declare `traymax=0`. The DDS profiles also require
`spintype='liquids'` in the site globals. Sample changes require idle
firmware and zero measured and target spin. An insertion can take ten seconds
as the firmware lowers eject air and seats the sample. The workstation waits
for the reported eject-air state, which appears in the instrument panel.
Use `readhw('loc'):$loc,$detected` for the signed sample location and probe
sensor. The legacy `readhw('eject')` returns zero. `sampledetected` is a
RustNMRJ readback name for the probe sensor. Autosampler sites need their
qualified sample-changer workflow.

### INOVA live console controls

Save the console address in **Instrument Configuration** and use **Refresh
status** to see the instrument state, measured spin, lock, VT and the sample
sensor. The console toolbar displays the most recent snapshot for one minute.
Run the same operations from the VNMR command strip or a MAGICAL macro:

```text
readhw('lockpower','lockgain','z1'):power,gain,z1value
sethw('lock','on')
sethw('z1',-150,'z2',20)
sethw('spin',20)
sethw('temp',25)
sethw('vt','off')
eject
insert
```

Controls use the original INOVA monitor and X-parser. The application checks
the console's idle state, its installed configuration, and the reported
values after each batch. The `nowait` form returns when the change is
submitted. Use `readhw` for read-back after `nowait`. Ordinary nonzero
spinner targets require a calibrated limit in Instrument Configuration
when the firmware supplies none. The spinner and VT show the requested
and measured values separately. VT uses the experiment's `vtc` and temperature limits.
Manual eject and insert use the console's eject air and sample sensor.
Use **Copy Diagnostics** for the log path and the last workstation, hardware,
and acquisition messages. Hardware requests are also recorded under the
user's `inova-data/logs` directory.


### INOVA COSY acquisition

Open a calibrated `COSY` parameter set with `rtp` and type `go`. The Rust
compiler generates the indirect delays from `ni`, `sw1`, and the saved
initial `d2`. It emits the original three phase tables and alternate
increment correction, and saves the FIDs with the matching `arraydim`.
Use `ft2d` or `wft2d` on the completed archive.

This path covers absolute-value COSY at `phase=1` on the supported two-channel
INOVA AP-bus configuration. It supports the standard `sspul='y'`
rectangular z-gradient preparation and the `rfband='cc'` H1 configuration
with C13 in standby. Saved `array='d2'` uses VNMR's increment rule based
on the first `d2`, `ni`, and `sw1`. The compiler also supports hard
presaturation at the saved `satpwr` and `satfrq`, and the even-count CPMG
train from `cpmgpw`, `cpmglt`, and `cpmgbt`. It checks the active RF
channel's power limit and the combined scan energy. Shaped presaturation,
purge, WET, shaped gradients, and multiple arrayed parameters are pending.


### Custom VNMR pulse source and CM MAS

Put trusted pulse source in `~/vnmrsys/psglib` or the configured
installation's `psglib` directory. The experiment's `seqfil` selects the
source by name. Rust parses the `pulsesequence()` body and generates the
usual INOVA acquisition around supported instructions. The current subset
covers `status`, `delay`, `hsdelay`, `pulse`, `rgpulse`, `shaped_pulse`,
numeric `getval` expressions, scalar `double` assignments, fixed phases and
`oph`. Shaped pulses use a named `.RF` file from the user or installation
`shapelib` and the first physical waveform generator. For supported carbon
experiments, `status(C)` starts proton decoupling with `dm='nny'`. Use
`dmm='c'` for CW or `dmm='p'` or `'ccp'` with a named `.DEC` pattern,
`dmf`, and `dres` for programmed decoupling. The C PSG fixtures include
`hostecho`, `hostshape`, carbon `s2pul` with CW and WALTZ-16, and
carbon `hostshape` using both waveform generators in one scan.

For an INOVA with a serial-connected CM MAS controller, set **CM MAS serial
port** in Instrument Configuration. `sethw('spin',6000)` sets a speed
within the controller's reported module limit and checks its setpoint.
`sethw('masOn',0)` starts the rotor and `sethw('masOff',0)` issues the stop
command in the serial simulator. `readhw('spin','spinset')` reports the
measured and requested speed. The hardware log records both readings. With the site's `spintype='mas'` setting,
the pulse compiler leaves spinning to the CM controller as the original PSG
does. Automatic coordination of MAS start and stop with an experiment remains
pending.

## License and package notices

See [LICENSE](LICENSE), [NOTICE.md](NOTICE.md), and the
[license review and packaging instructions](LICENSE-REVIEW.md).
