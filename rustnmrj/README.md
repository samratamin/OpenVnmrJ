# RustNMRJ

RustNMRJ is a replacement workstation for OpenVnmrJ. The design goal is
the familiar VNMR workflow and command language with a modern Rust desktop,
simple installation, and an open native runtime without Java. The current
desktop opens and processes archived data in a VNMR-style workspace.
The default desktop starts no Java or legacy VNMR processes. Linux console
status is read-only while native acquisition is developed. A separate, optional
reference build can validate workflows through OpenVnmrJ while preserving the
existing console firmware.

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
after inspecting the FID. Forward F1 `lpfft` uses the saved fit window, filter
length, and extension settings. The shipped HSQC and zTOCSY archives run with
their saved linear-prediction recipes. **F1 method** can switch the session
to a Fourier-only recipe.

The native path covers complete, hypercomplex phase-paired 2D FIDs with
Fourier processing in F2, forward linear prediction or Fourier processing in
F1, exponential or Gaussian weighting, first-point factors, zero-filling,
and phased contours. Backward and autoregressive LP, other indirect
quadrature schemes, multidimensional file writing, baseline correction, and
higher dimensions remain pending. Full quadrature comparisons with OpenVnmrJ
cover both the saved forward-LP recipes and Fourier-only runs.

### Native INOVA transport

On a configured Linux INOVA host, **Tools → Instrument Configuration →
Test INOVA heartbeat** contacts the original broker and reports its reply.
`rustnmrj --probe-inova CONSOLE_IPV4` runs that exchange from a terminal
with explicit targeting. The loopback tests exercise the broker, the two
experiment channels, the heartbeat bytes, and console status decoding.
A running legacy Expproc may already own the channel, in which case the
broker reports it as occupied.

`rustnmrj --replay-inova-fid UPLOAD PROCPAR OUTPUT.fid` replays complete
single-receiver INOVA FID-upload frames into a new VNMR archive. It accepts
raw integer samples, and requires a separate matching procpar and captures
without interleaving, DSP decimation, or block-size accumulation. It reports
truncation and console termination codes and publishes an archive only after
all expected FIDs are decoded.

The native transport does not yet submit experiments, attach the FID receiver
to a live acquisition, or replace Mercury or DDR communications.

## Test the Linux reference acquisition adapter

The reference adapter is a development and validation build. Launch it with
`cargo run --locked --features reference-runtime` when comparing live workflows
with the installed OpenVnmrJ runtime.

Use the OpenVnmrJ installation for the console family already installed on the
instrument. RustNMRJ calls that installation's `setacq`, `Expproc`,
`Vnmrbg`, and pulse-sequence programs. The OpenVnmrJ build in this checkout
includes the Ubuntu compatibility and acquisition logging changes.

1. Start RustNMRJ as your normal workstation user. Under **Tools → Instrument Configuration**, select
   INOVA, Mercury, or DDR, enter the installed VNMR path (normally `/vnmr`),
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
and reference acquisition submission and abort. Live acquisition control,
console monitoring, tune/lock/shim and sample handling, experiment templates,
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
