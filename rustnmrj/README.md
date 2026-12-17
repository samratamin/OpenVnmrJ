# RustNMRJ

RustNMRJ is a replacement workstation for OpenVnmrJ. The design goal is
the familiar VNMR workflow and command language with a modern Rust desktop,
simple installation, and an open native runtime without Java. The current
desktop opens and processes archived data in a VNMR-style workspace.
The default desktop starts no Java or legacy VNMR processes. On macOS and Linux,
native INOVA acquisition can compile a supported `s2pul` experiment in Rust
and submit it over the original firmware protocol. The optional reference runtime covers console and workflow
variants that still need porting.

## Run the desktop

From the checkout, build with Rust 1.89 or later.

```sh
cd rustnmrj
cargo run --locked
```

On a minimal Ubuntu X11 installation, install the desktop runtime libraries
before launching the preview.

```sh
sudo apt install libxkbcommon-x11-0 libgl1 libegl1
```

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

## Use VNMR commands

The VNMR command field stays above the graphics canvas.
Use the usual spelling for the native commands currently available:

- `rt('path')` opens a VNMR experiment directory.
- `df` displays the FID.
- `ft` processes the selected trace. `wft` supports exponential
  and Gaussian weighting and reports weighting functions that are still
  missing.
- `ds` displays the spectrum. `rp=`, `lp=`, and `fn=` set phase and transform
  parameters for the current display or the next transform, as appropriate.
- A query such as `sw?` or `seqfil?` shows the current VNMR parameter value.
- The up and down arrows recall commands. **Text Output** shows the transcript.

### MAGICAL macros

The Rust command line runs single commands or a sequence of MAGICAL statements.
It resolves macro files from the current archive's neighboring `maclib`, the
OS user's `~/vnmrsys/maclib`, the configured VNMR installation's `maclib`, and
the checked-out common macro library. Macro frames have local `$1` arguments,
`$#`, return variables, arithmetic, conditionals, and loops. A macro can wait
for an archive or transform to finish before issuing its next command.
The shipped `getppm` macro is covered by a regression test. Unported
commands, parameter writes, and syntax report a macro name and line. Existing
macros can mix supported and pending features.

### 2D processing

Open a `phase=1,2` experiment and use **Process → Transform 2D** or **Weight &
Transform 2D**. The `ft2da` and `wft2da` variants read the saved `f1coef`;
`ft2d` and `wft2d` accept explicit quadrature coefficients and `'ptype'` or
`'ntype'`. The graphics canvas displays positive and negative contours with
F2 and F1 calibrated separately. Run `dconi` to return to the contour display
after inspecting the FID. The F1 transform reads the saved `lpfft` or
`lparfft` method, forward or backward direction, fit window, filter length, and
extension settings. Use the usual VNMR parameter assignments to edit the recipe.
The shipped HSQC and zTOCSY archives run with their saved recipes. **F1 method**
can switch the session to a Fourier-only recipe.

The native path covers complete, hypercomplex phase-paired 2D FIDs with
Fourier processing in F2, linear prediction or Fourier processing in F1,
exponential or Gaussian weighting, first-point factors, zero-filling, and
phased contours. As in the legacy 2D transform, F1 uses the first value of
arrayed LP parameters. Other indirect quadrature schemes, multidimensional
file writing, baseline correction, and higher dimensions remain pending. Full
quadrature comparisons with OpenVnmrJ cover Fourier-only runs, both saved
forward-LP recipes, and backward and autoregressive HSQC runs.

### Native INOVA acquisition

On macOS or Linux, choose **INOVA** under **Tools → Instrument Configuration**
and enter the console's IPv4 address. On a Linux host provisioned with setNIC,
a blank address uses the installed INOVA subnet. **Test INOVA heartbeat**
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

The native compiler covers stock 1D `s2pul`, including saved `d1` or `d2`
arrays, for the supported two-channel digital INOVA configuration. It handles
calibrated lock settings, pulse timing, receiver settings, both sample widths, and
probe-power
checks. Configuration coverage is limited to the two-channel AP-bus routing
and hardware options verified against the reference compiler. It reports
unsupported sequence names or configurations before connecting. Other pulse
sequences can use **Select Compiled PSG Bundle** in Acquire or
`go('bundle directory')` with a calibrated `.Code`, `.RTpars`, `procpar`, and
any compiler-generated `.Tables` or `.RF` files.

Run `rustnmrj --inspect-inova-experiment EXPERIMENT VNMR_SYSTEM GLOBALS` to
compile offline, or `rustnmrj --inspect-inova-bundle DIRECTORY` to validate an
existing bundle. The tests compare the Rust compiler's A-code, real-time
parameters, and phase tables with the original OpenVnmrJ C PSG. The INOVA
simulator exercises compilation from the saved parameters, the three firmware
channels, program downloads, FID return, and abort acknowledgement.

The native transport supports one receiver, full-FID transfers, and fresh,
non-interleaved runs without host DSP decimation. It accepts ordinary
cumulative block-size updates. Resume, block-size clearing, sample handling,
and live qualification remain pending.

`rustnmrj --replay-inova-fid UPLOAD PROCPAR OUTPUT.fid` replays a captured FID
stream into a new archive without opening a connection. It reports truncation
and publishes the archive after decoding the expected FIDs.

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

The client covers archived traces, phase-paired 2D processing, a subset of MAGICAL,
instrument profiles and host status, INOVA heartbeat diagnostics and upload replay,
native INOVA `s2pul` compilation and acquisition, compiled C PSG bundle support,
and reference acquisition for other console families. Live INOVA qualification,
additional pulse sequences, full console monitoring, tune/lock/shim and sample handling,
other multidimensional recipes, and specialized automation remain migration work.

[Repository component map and migration checkpoints](COMPONENTS.md)

## Compatibility and replacement criteria

Keep the VNMR command vocabulary, archived data, and normal operator workflow
as acceptance criteria. Each native processing command needs numerical
comparison with the reference engine. Existing macros need a language
compatibility suite before the old interpreter can be retired. A new native
console service must pass the same protocol, state, sequencing, and
instrument tests on each supported console with its existing firmware.
The finished workstation should require no Java runtime or OpenVnmrJ
executables.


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
values after each batch. The spinner and VT show the requested and measured
values separately. VT uses the experiment's `vtc` and temperature limits.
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
INOVA AP-bus configuration with saturation, steady state, WET, CPMG, and
explicit arrays disabled.
