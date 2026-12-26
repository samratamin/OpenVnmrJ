// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// Native host-side INOVA acquisition over the original firmware protocol.
use super::{
    ABORT_ACK_TIMEOUT, Alert, BROKER_PORT, Channel, CleanupNotice, FRAME_SIZE, WriteReservation,
    connect_channel, control, i32_at, read_exact_before, upload,
};
use crate::{
    fid::{Parameters, apply_numeric_overrides, apply_scalar_overrides},
    instrument::ConsoleFamily,
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, BufRead, BufReader, Read, Seek, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
    thread,
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(4);
const ABORT_NOTICE: Alert = Alert {
    done: 16,
    event: 16,
};
const RECEIVE_POLL: Duration = Duration::from_millis(150);
const ACQ_IDLE: i16 = 10;
const ACODE_BUFFER: u16 = 21_839;
const RTVAR_BUFFER: u32 = 0x00aa_aaaa;
// From INOVA C PSG's lc_index.h (including the two-word table header).
const PSG_RTVAR_WORDS: usize = 93;
const CLEAR_BLOCKS_WORD: usize = 92;
const ACODE_STATUS: u32 = 123_454_321;
const DOWNLOAD_COMPLETE: u32 = 6_543_210;
const DOWNLOAD_ABORTED: u32 = 9_876_543;
const MAX_BUFFER: usize = 512 * 1024;
const MAX_PROGRAM: u64 = 64 * 1024 * 1024;

pub(crate) struct Job {
    cancel: Arc<AtomicBool>,
    pub progress: Receiver<Event>,
}

pub(crate) enum Event {
    Progress(String),
    Status(control::Snapshot),
    DdsCompiled(crate::psg::custom::AcquisitionEdits),
    Complete(Result<Outcome>),
}

pub(crate) enum Source {
    Experiment {
        procpar: PathBuf,
        runtime: PathBuf,
        globals: PathBuf,
        edits: BTreeMap<String, f64>,
        flags: Vec<(String, String)>,
    },
    DdsExperiment(crate::ddr::DdsExperiment),
    Bundle(PathBuf),
}

pub(crate) struct Outcome {
    pub archive: Option<PathBuf>,
    pub message: String,
    pub failed: bool,
}

impl Job {
    #[cfg(test)]
    pub(crate) fn test_events() -> (Self, mpsc::Sender<Event>) {
        let (send, progress) = mpsc::channel();
        (
            Self {
                cancel: Arc::new(AtomicBool::new(false)),
                progress,
            },
            send,
        )
    }

    pub fn start(
        address: Ipv4Addr,
        console: ConsoleFamily,
        mut source: Source,
        folder: PathBuf,
        recalled_parameters: Option<Arc<[u8]>>,
    ) -> Self {
        let (send, progress) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancellation = cancel.clone();
        thread::spawn(move || {
            let family = console.label();
            let result = (|| -> Result<Outcome> {
                let log_directory = folder.join("logs");
                fs::create_dir_all(&log_directory)
                    .context("Create console acquisition log directory")?;
                let (record, path) = tempfile::Builder::new()
                    .prefix(if console.is_dds() {
                        "dds-"
                    } else if console == ConsoleFamily::Mercury {
                        "mercury-"
                    } else {
                        "inova-"
                    })
                    .suffix(".log")
                    .tempfile_in(log_directory)?
                    .keep()
                    .context("Create persistent acquisition log")?;
                let log = |message: String| {
                    let mut file = &record;
                    let _ = writeln!(file, "{message}");
                    let _ = send.send(Event::Progress(message));
                };
                log(format!("{family} log {}", path.display()));
                let result = (|| {
                    crate::instrument::require_native_simulator(address)?;
                    let source_procpar = match &mut source {
                        Source::Experiment { procpar, .. } => Some(procpar),
                        Source::DdsExperiment(experiment) => Some(&mut experiment.procpar),
                        Source::Bundle(_) => None,
                    };
                    let _snapshot = if let (Some(procpar), Some(bytes)) =
                        (source_procpar, recalled_parameters)
                    {
                        log(format!(
                            "Using recalled VNMR parameters from {}",
                            procpar.display()
                        ));
                        let mut snapshot = tempfile::Builder::new()
                            .prefix("rustnmrj-current-")
                            .tempfile()?;
                        snapshot
                            .write_all(&bytes)
                            .context("Write recalled VNMR parameters for compilation")?;
                        *procpar = snapshot.path().to_owned();
                        Some(snapshot)
                    } else {
                        None
                    };
                    let observe = |snapshot| {
                        let _ = send.send(Event::Status(snapshot));
                    };
                    let program = match source {
                        Source::Experiment {
                            procpar,
                            runtime,
                            globals,
                            edits,
                            flags,
                        } => {
                            log(format!("Rust PSG compiling {}", procpar.display()));
                            log(format!(
                                "{family} calibration {} and {}",
                                runtime.join("conpar").display(),
                                globals.display()
                            ));
                            let flags = flags
                                .iter()
                                .map(|(name, value)| (name.as_str(), value.as_str()));
                            Program::from_experiment(
                                console, &procpar, &runtime, &globals, edits, flags,
                            )
                        }
                        Source::DdsExperiment(experiment) => {
                            return crate::ddr::run_dds_experiment(
                                address,
                                console,
                                &experiment,
                                &folder,
                                &cancellation,
                                &log,
                                &|event| {
                                    let _ = send.send(event);
                                },
                            );
                        }
                        Source::Bundle(bundle) => {
                            log(format!("PSG bundle {}", bundle.display()));
                            if console.is_dds() {
                                return crate::ddr::acquire(
                                    address,
                                    console,
                                    &bundle,
                                    &folder,
                                    &cancellation,
                                    &log,
                                    &observe,
                                );
                            }
                            Program::open_for(&bundle, console)
                        }
                    }?;
                    log(format!(
                        "Ready to download {} A-code blocks, {} tables, and {} real-time parameter words",
                        program.acodes.len(),
                        program.tables.len(),
                        program.rtpars.len() / 4
                    ));
                    program.run(
                        SocketAddr::from((address, BROKER_PORT)),
                        &folder,
                        &cancellation,
                        &log,
                        &observe,
                    )
                })();
                let mut file = &record;
                let written = match &result {
                    Ok(outcome) => writeln!(file, "{}", outcome.message),
                    Err(error) => writeln!(file, "{error:#}"),
                };
                if let Err(error) = written.and_then(|()| record.sync_data()) {
                    let _ = send.send(Event::Progress(format!(
                        "Could not finish the acquisition log: {error}"
                    )));
                }
                result
            })();
            let _ = send.send(Event::Complete(result));
        });
        Self { cancel, progress }
    }

    pub fn abort(&self) -> bool {
        !self.cancel.swap(true, Ordering::Release)
    }
}

pub(crate) fn inspect_bundle(bundle: &Path, console: ConsoleFamily) -> Result<String> {
    let program = Program::open_for(bundle, console)?;
    Ok(format!(
        "{} A-code blocks ({} bytes per fixed buffer), {} tables, {} FIDs",
        program.acodes.len(),
        program.buffer_size,
        program.tables.len(),
        program.layout.elements()
    ))
}

pub(crate) fn inspect_experiment(
    experiment: &Path,
    runtime: &Path,
    globals: &Path,
    console: ConsoleFamily,
) -> Result<String> {
    let procpar = if experiment.is_dir() {
        experiment.join("procpar")
    } else {
        experiment.to_owned()
    };
    let program =
        Program::from_experiment(console, &procpar, runtime, globals, BTreeMap::new(), [])?;
    Ok(format!(
        "Rust PSG compiled {} A-code blocks, {} phase tables, {} samples per FID",
        program.acodes.len(),
        program.tables.len(),
        program.layout.samples()
    ))
}

#[derive(Clone, Copy)]
enum Endian {
    Little,
    Big,
}

impl Endian {
    fn read(self, bytes: [u8; 4]) -> u32 {
        match self {
            Self::Little => u32::from_le_bytes(bytes),
            Self::Big => u32::from_be_bytes(bytes),
        }
    }
}

struct Program {
    console: ConsoleFamily,
    procpar: Vec<u8>,
    layout: upload::Layout,
    acodes: Vec<Vec<u8>>,
    rtpars: Vec<u8>,
    tables: Vec<Vec<u8>>,
    waveform: Option<Vec<u8>>,
    buffer_size: usize,
}

impl Program {
    fn acquisition_layout(console: ConsoleFamily, params: &Parameters) -> Result<upload::Layout> {
        if console == ConsoleFamily::Mercury {
            upload::Layout::from_mercury_parameters(params)
        } else {
            upload::Layout::from_parameters(params)
        }
    }

    fn from_experiment<'a>(
        console: ConsoleFamily,
        procpar: &Path,
        runtime: &Path,
        globals: &Path,
        mut edits: BTreeMap<String, f64>,
        flags: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> Result<Self> {
        let parameters = read_asset(procpar, 8 * 1024 * 1024)?;
        let saved = Parameters::load_bytes(&parameters)?;
        if (edits.contains_key("np") || edits.contains_key("sw")) && saved.number("at").is_some() {
            let points = edits
                .get("np")
                .copied()
                .or_else(|| saved.number("np"))
                .context("Missing np")?;
            let sweep = edits
                .get("sw")
                .copied()
                .or_else(|| saved.number("sw"))
                .context("Missing sw")?;
            ensure!(sweep > 0.0, "Acquisition sweep width must be positive");
            edits.insert("at".into(), points / (2.0 * sweep));
        }
        let calibration = ["lockpower", "lockgain", "lockphase", "z0"]
            .into_iter()
            .filter_map(|name| edits.remove(name).map(|value| (name, value)))
            .collect::<Vec<_>>();
        let mut parameters = apply_numeric_overrides(parameters, &edits)?;
        for (name, value) in flags {
            crate::psg::validate_flag(name, value)?;
            parameters = apply_scalar_overrides(parameters, &BTreeMap::new(), Some((name, value)))?;
        }
        let params = Parameters::load_bytes(&parameters)?;
        let mut dimensions = BTreeMap::new();
        crate::psg::update_sized_parameters(&params, &mut dimensions)?;
        let parameters = apply_numeric_overrides(parameters, &dimensions)?;
        let params = Parameters::load_bytes(&parameters)?;
        let layout = Self::acquisition_layout(console, &params)?;
        let pulse = if console == ConsoleFamily::Mercury {
            crate::psg::compile_mercury(&params, runtime, globals, &calibration)?
        } else {
            crate::psg::compile(&params, runtime, globals, &calibration)?
        };
        Ok(Self {
            console,
            procpar: parameters,
            layout,
            buffer_size: pulse
                .acodes
                .iter()
                .map(Vec::len)
                .max()
                .context("No A-code produced by Rust PSG")?,
            acodes: pulse.acodes,
            rtpars: pulse.rtpars,
            tables: pulse.tables,
            waveform: pulse.waveform,
        })
    }

    fn open_for(folder: &Path, console: ConsoleFamily) -> Result<Self> {
        let mut selected = None;
        for entry in
            fs::read_dir(folder).with_context(|| format!("Open PSG bundle {}", folder.display()))?
        {
            let path = entry?.path();
            if path.extension().is_some_and(|name| name == "Code") {
                ensure!(
                    selected.is_none(),
                    "The PSG bundle has more than one .Code file"
                );
                selected = Some(path);
            }
        }
        let code = selected.context("The PSG bundle has no .Code file")?;
        let parameters = read_asset(&folder.join("procpar"), 8 * 1024 * 1024)?;
        let params = Parameters::load_bytes(&parameters)?;
        let layout = Self::acquisition_layout(console, &params)?;
        // With a single receiver and no interleaving/resume, C PSG generates
        // one code block per acquisition cycle.
        let cycles = params
            .number("acqcycles")
            .unwrap_or(f64::from(layout.elements()));
        ensure!(
            cycles == f64::from(layout.elements()),
            "This PSG bundle needs one C PSG acquisition cycle per FID"
        );
        let data = read_asset(&code, MAX_PROGRAM)?;
        let little = decode_acodes(&data, cycles as usize, Endian::Little);
        let big = decode_acodes(&data, cycles as usize, Endian::Big);
        let (acodes, endian) = match (little, big) {
            (Ok(blocks), Err(_)) => (blocks, Endian::Little),
            (Err(_), Ok(blocks)) => (blocks, Endian::Big),
            (Ok(_), Ok(_)) => bail!("The PSG .Code header byte order is ambiguous"),
            (Err(little), Err(big)) => {
                bail!("Invalid C PSG .Code file\nLittle-endian: {little:#}\nBig-endian: {big:#}")
            }
        };
        let (revision, rt_words, clear_word) = if console == ConsoleFamily::Mercury {
            // kpsg/REV_NUMS.h and kpsg/lc_index.h.
            (1, 76, 75)
        } else {
            (6, PSG_RTVAR_WORDS, CLEAR_BLOCKS_WORD)
        };
        // C PSG checks its interpreter revision ahead of hardware setup in
        // the first block. Decode instruction boundaries to avoid matching operands.
        let mut instructions = acodes[0][2..]
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_be_bytes);
        let mut revision_found = false;
        while let Some(opcode) = instructions.next() {
            let count = instructions.next().context("Truncated PSG instruction")?;
            if opcode == 93 {
                revision_found = count == 2
                    && instructions.next() == Some(revision)
                    && instructions.next() == Some(0);
                break;
            }
            if opcode == 91
                || instructions.by_ref().take(usize::from(count)).count() != usize::from(count)
            {
                break;
            }
        }
        ensure!(
            console != ConsoleFamily::Mercury || revision_found,
            "The compiled A-code revision is incompatible with {}",
            console.label()
        );
        let rtpars = read_asset(&code.with_extension("RTpars"), MAX_BUFFER as u64)?;
        ensure!(
            rtpars.len() >= 16 && rtpars.len().is_multiple_of(4),
            "Invalid PSG .RTpars length"
        );
        ensure!(
            word(&rtpars, 4, Endian::Big)? == RTVAR_BUFFER
                && word(&rtpars, 0, Endian::Big)? as usize == rtpars.len() / 4 - 2,
            "Invalid INOVA real-time parameter buffer header"
        );
        ensure!(
            word(&rtpars, 8, Endian::Big)? == layout.samples(),
            "The compiled INOVA and procpar point counts differ"
        );
        ensure!(
            if console == ConsoleFamily::Mercury {
                rtpars.len() / 4 == rt_words
            } else {
                rtpars.len() / 4 >= rt_words
            },
            "Unexpected real-time parameter table length for {}",
            console.label()
        );
        ensure!(
            console != ConsoleFamily::Mercury || word(&rtpars, 43 * 4, Endian::Big)? == 4,
            "Mercury acquisition requires the firmware's 32-bit sample precision"
        );
        ensure!(
            word(&rtpars, clear_word * 4, Endian::Big)? == 0,
            "INOVA block-size clearing requires a different accumulation mode"
        );
        let tables = optional_asset(&code.with_extension("Tables"))?
            .map(|data| decode_tables(&data, endian))
            .transpose()?
            .unwrap_or_default();
        let waveform = optional_asset(&code.with_extension("RF"))?;
        let buffer_size = acodes
            .iter()
            .map(Vec::len)
            .max()
            .context("No INOVA A-codes")?;
        Ok(Self {
            console,
            procpar: parameters,
            layout,
            acodes,
            rtpars,
            tables,
            waveform,
            buffer_size,
        })
    }

    fn run(
        &self,
        broker: SocketAddr,
        save_root: &Path,
        cancel: &AtomicBool,
        log: &impl Fn(String),
        observe: &impl Fn(control::Snapshot),
    ) -> Result<Outcome> {
        let family = self.console.label();
        fs::create_dir_all(save_root).context("Create native acquisition data directory")?;
        let staging = tempfile::Builder::new()
            .prefix(".inova-")
            .tempdir_in(save_root)?;
        let mut fid = File::create(staging.path().join("fid"))?;
        fs::write(staging.path().join("procpar"), &self.procpar)?;
        if cancel.load(Ordering::Acquire) {
            return Ok(cancelled_before_start());
        }

        let mut reservation = WriteReservation::acquire(broker)?;
        log(format!("Connecting to {family} broker {broker}"));
        let mut control = connect_channel(broker, 1, TIMEOUT)?;
        let mut cleanup = CleanupNotice::default();
        let status = control.status(TIMEOUT, |alert| {
            log(format!("{family} {alert}"));
            cleanup.record(alert);
        });
        let mut monitor = ControlMonitor::start(&mut control.input, family, log, cleanup);
        monitor.drain(&mut control.input, family, log, observe);
        monitor.verify_prior_cleanup(&mut control.input, family, log, observe, &mut reservation)?;
        ensure!(
            monitor.frames.is_some(),
            "{family} channel 1 monitoring is unavailable"
        );
        let status = status.context("Check the console state before go")?;
        ensure!(
            status.state == ACQ_IDLE,
            "{family} console is not idle (state {})",
            status.state
        );
        log("Console reports idle".into());
        let transfers = connect_channel(broker, 2, TIMEOUT).and_then(|receiver| {
            connect_channel(broker, 3, TIMEOUT).map(|downloader| (receiver, downloader))
        });
        monitor.drain(&mut control.input, family, log, observe);
        monitor.verify_prior_cleanup(&mut control.input, family, log, observe, &mut reservation)?;
        ensure!(
            monitor.frames.is_some(),
            "{family} channel 1 monitoring is unavailable"
        );
        let (mut receiver, downloader) = transfers?;
        if cancel.load(Ordering::Acquire) {
            return Ok(cancelled_before_start());
        }
        let mut download = Download(downloader);
        reservation.waiting_for_cleanup = true;
        download.command("startExp none none 0 1 0")?;
        log(format!(
            "{family} channels 1, 2, and 3 connected; firmware acknowledged startExp"
        ));
        let label = buffer_label();
        let mut abort_sent = false;
        let mut parser_sent = false;
        let transfer = (|| -> Result<()> {
            download.dynamic(&format!("{label}rtv"), &self.rtpars)?;
            if cancel.load(Ordering::Acquire) {
                return Ok(());
            }
            if !self.tables.is_empty() {
                download.tables(&label, &self.tables)?;
            }
            if cancel.load(Ordering::Acquire) {
                return Ok(());
            }
            if let Some(waveform) = &self.waveform {
                download.dynamic(&format!("{label}wf"), waveform)?;
            }
            if cancel.load(Ordering::Acquire) {
                return Ok(());
            }

            // The firmware parser can wait for its first fixed buffer
            // while the downlink task receives it.
            let available = download
                .command(&format!(
                    "downLoad Fixed {label} {} {} 0",
                    self.buffer_size,
                    self.acodes.len() + 1
                ))?
                .context("Missing INOVA A-code buffer count")?;
            ensure!(available > 0, "INOVA reports no free A-code buffers");
            monitor.drain(&mut control.input, family, log, observe);
            if monitor.frames.is_none() {
                download.terminal(self.buffer_size, DOWNLOAD_ABORTED)?;
                bail!("{family} channel 1 closed before PARSE_ACODE");
            }
            if monitor.cleanup.stop.is_some() || cancel.load(Ordering::Acquire) {
                download.terminal(self.buffer_size, DOWNLOAD_ABORTED)?;
                return Ok(());
            }
            parser_sent = true;
            control.frame(&format!(
                "3\nPARSE_ACODE {label}, {}, {}, 0;",
                self.acodes.len(),
                self.tables.len()
            ))?;
            log(format!(
                "{family} accepted the downlink; requested PARSE_ACODE for {label}"
            ));
            let zeros = vec![0; self.buffer_size];
            for block in &self.acodes {
                monitor.drain(&mut control.input, family, log, observe);
                if monitor.cleanup.stop.is_some() || monitor.frames.is_none() {
                    download.terminal(self.buffer_size, DOWNLOAD_ABORTED)?;
                    ensure!(
                        monitor.frames.is_some(),
                        "{family} channel 1 closed during download"
                    );
                    return Ok(());
                }
                if cancel.load(Ordering::Acquire) {
                    abort_console(&mut control, &mut abort_sent, log)?;
                    download.terminal(self.buffer_size, DOWNLOAD_ABORTED)?;
                    return Ok(());
                }
                download
                    .0
                    .output
                    .write_all(block)
                    .context("Send compiled INOVA A-code")?;
                download
                    .0
                    .output
                    .write_all(&zeros[..self.buffer_size - block.len()])
                    .context("Pad compiled INOVA A-code buffer")?;
            }
            monitor.drain(&mut control.input, family, log, observe);
            if monitor.cleanup.stop.is_some() || monitor.frames.is_none() {
                download.terminal(self.buffer_size, DOWNLOAD_ABORTED)?;
                ensure!(
                    monitor.frames.is_some(),
                    "{family} channel 1 closed before the downlink finished"
                );
                return Ok(());
            }
            download.terminal(self.buffer_size, DOWNLOAD_COMPLETE)?;
            log(format!(
                "Sent {} compiled A-code buffers; waiting for FIDs",
                self.acodes.len()
            ));
            Ok(())
        })();
        if let Err(error) = transfer {
            monitor.drain(&mut control.input, family, log, observe);
            if let Some((alert, _)) = monitor.cleanup.stop {
                if !parser_sent {
                    reservation.waiting_for_cleanup =
                        !monitor.wait_ready(&mut control.input, family, log, observe, None);
                    return Err(error)
                        .context(format!("{family} reported {alert} before parsing began"));
                }
                log(format!("{family} stopped the transfer: {error:#}"));
            } else if parser_sent {
                if let Err(abort_error) = abort_console(&mut control, &mut abort_sent, log) {
                    return Err(error).context(format!(
                        "INOVA transfer failed and abort could not be confirmed: {abort_error:#}"
                    ));
                }
                reservation.waiting_for_cleanup = !monitor.wait_ready(
                    &mut control.input,
                    family,
                    log,
                    observe,
                    abort_sent.then_some(ABORT_NOTICE),
                );
                return Err(error).context(
                    "INOVA transfer failed. Abort was sent; its FID acknowledgement was not received",
                );
            } else {
                let ended = download.command("endExp none none 0 1 0").is_ok();
                monitor.drain(&mut control.input, family, log, observe);
                if monitor.cleanup.stop.is_some()
                    || error.is::<AllocationError>()
                    || monitor.frames.is_none()
                {
                    reservation.waiting_for_cleanup =
                        !monitor.wait_ready(&mut control.input, family, log, observe, None);
                } else {
                    reservation.waiting_for_cleanup = !ended;
                }
                return Err(error).context("Prepare the INOVA experiment");
            }
        }
        if !parser_sent {
            if let Some((alert, _)) = monitor.cleanup.stop {
                reservation.waiting_for_cleanup =
                    !monitor.wait_ready(&mut control.input, family, log, observe, None);
                bail!("{family} reported {alert} before parsing began");
            }
            download.command("endExp none none 0 1 0")?;
            monitor.drain(&mut control.input, family, log, observe);
            if let Some((alert, _)) = monitor.cleanup.stop {
                reservation.waiting_for_cleanup =
                    !monitor.wait_ready(&mut control.input, family, log, observe, None);
                bail!("{family} reported {alert} before parsing began");
            }
            ensure!(
                monitor.frames.is_some(),
                "{family} channel 1 closed before endExp cleanup could be verified"
            );
            reservation.waiting_for_cleanup = false;
            return Ok(cancelled_before_start());
        }

        receiver.input.set_read_timeout(Some(RECEIVE_POLL))?;
        let mut reader = AcquisitionInput {
            stream: &mut receiver.input,
            control: &mut control,
            cancel,
            abort_sent,
            abort_deadline: abort_sent.then(|| Instant::now() + ABORT_ACK_TIMEOUT),
            monitor,
            family,
            log,
            observe,
            terminal_deadline: None,
        };
        let mut buffered = BufReader::new(&mut reader);
        let mut warnings = upload::Warnings::default();
        let mut report_warning = |warning| {
            if warnings.record(warning) {
                log(format!("{family} warning {warning}"));
            }
        };
        let mut upload = upload::receive(
            &mut buffered,
            &mut fid,
            &self.layout,
            true,
            &mut report_warning,
        );
        buffered.get_mut().drain_status();
        if let Ok(outcome) = &mut upload
            && outcome.early_end.is_none()
        {
            match after_final_fid(&mut buffered, report_warning) {
                Ok(status) => outcome.early_end = status,
                Err(error) => upload = Err(error),
            }
        }
        if let Some(summary) = warnings.omitted_message() {
            log(format!("{family} {summary}"));
        }
        let reader = buffered.into_inner();
        let requires_cleanup = upload.is_err()
            || upload
                .as_ref()
                .is_ok_and(|upload| upload.early_end.is_some())
            || reader.monitor.cleanup.stop.is_some()
            || reader.monitor.frames.is_none();
        let terminal_notice = upload
            .as_ref()
            .ok()
            .and_then(|upload| upload.early_end)
            .map(|(done, event)| Alert {
                done: done as i32,
                event: event as i32,
            })
            .filter(|alert| alert.stops_acquisition());
        let block_size = self.layout.archive_block_size();
        let (completed, mut message, mut failed) = match upload {
            Ok(upload) => {
                let completed = upload.completed;
                match (upload.early_end, reader.monitor.cleanup.stop) {
                    (Some((16, 16)), _) if reader.abort_sent => (
                        completed,
                        format!("{family} confirmed abort (16); saved {completed} complete FIDs"),
                        false,
                    ),
                    (Some((done, error)), _) => (
                        completed,
                        format!(
                            "{family} stopped with done code {done}, error {error}; saved {completed} complete FIDs"
                        ),
                        true,
                    ),
                    (None, Some((alert, _))) => (
                        completed,
                        format!("{family} reported {alert}; saved {completed} complete FIDs"),
                        true,
                    ),
                    (None, None) => (
                        completed,
                        format!("{family} acquisition complete; saved {completed} FIDs"),
                        false,
                    ),
                }
            }
            Err(error) => {
                let error = if let Some((alert, _)) = reader.monitor.cleanup.stop {
                    error.context(format!(
                        "{family} reported {alert}; no terminal FID status was received"
                    ))
                } else {
                    let abort = abort_console(reader.control, &mut reader.abort_sent, log);
                    error.context(match abort {
                        Ok(()) => "The INOVA data stream failed. Abort was sent; its acknowledgement was not received".into(),
                        Err(error) => format!("The INOVA data stream failed and abort could not be sent: {error:#}"),
                    })
                };
                // The receiver writes full VNMR blocks in order. Discard an
                // unfinished tail and recover the complete preceding blocks.
                let length = fid
                    .metadata()
                    .context("Measure the interrupted INOVA FID stream")?
                    .len();
                let completed = (length.saturating_sub(32) / block_size) as u32;
                if completed == 0 {
                    reservation.waiting_for_cleanup = !reader.wait_ready(terminal_notice);
                    return Err(error);
                }
                (
                    completed,
                    format!("{error:#}\nRecovered {completed} complete FIDs"),
                    true,
                )
            }
        };
        if requires_cleanup {
            reservation.waiting_for_cleanup = !reader.wait_ready(terminal_notice);
            if reservation.waiting_for_cleanup {
                failed = true;
                message.push_str(
                    "\nFirmware cleanup unconfirmed. Writes remain blocked for this console.",
                );
            }
        } else {
            reservation.waiting_for_cleanup = false;
        }
        let archive = if completed == 0 {
            None
        } else {
            fid.set_len(32 + u64::from(completed) * block_size)?;
            fid.rewind()?;
            fid.write_all(&completed.to_be_bytes())?;
            fid.sync_all()?;
            drop(fid);
            Some(publish(staging, save_root, &label)?)
        };
        Ok(Outcome {
            archive,
            message,
            failed,
        })
    }
}

fn cancelled_before_start() -> Outcome {
    Outcome {
        archive: None,
        message: "INOVA acquisition cancelled before sending PARSE_ACODE".into(),
        failed: false,
    }
}

fn abort_console(control: &mut Channel, sent: &mut bool, log: &impl Fn(String)) -> Result<()> {
    if !*sent {
        control.frame("4\n").context("Send INOVA ABORTACQ")?;
        *sent = true;
        log("INOVA abort sent; waiting for the terminal FID status".into());
    }
    Ok(())
}

struct StatusFrames {
    bytes: [u8; FRAME_SIZE],
    filled: usize,
}

impl StatusFrames {
    fn drain(
        &mut self,
        stream: &mut TcpStream,
        mut observe: impl FnMut(&[u8; FRAME_SIZE]),
    ) -> io::Result<()> {
        // Limit work here so unsolicited status can never starve FID reads.
        for _ in 0..16 {
            match stream.read(&mut self.bytes[self.filled..]) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(count) => {
                    self.filled += count;
                    if self.filled == FRAME_SIZE {
                        observe(&self.bytes);
                        self.filled = 0;
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }
}

struct AcquisitionInput<'a, F, S> {
    stream: &'a mut TcpStream,
    control: &'a mut Channel,
    cancel: &'a AtomicBool,
    abort_sent: bool,
    abort_deadline: Option<Instant>,
    terminal_deadline: Option<Instant>,
    monitor: ControlMonitor,
    family: &'a str,
    log: &'a F,
    observe: &'a S,
}

struct ControlMonitor {
    frames: Option<StatusFrames>,
    cleanup: CleanupNotice,
}

fn stop_deadline(abort: Option<Instant>, stop: Option<(Alert, Instant)>) -> Option<Instant> {
    abort
        .into_iter()
        .chain(stop.map(|(_, deadline)| deadline))
        .min()
}

impl ControlMonitor {
    fn start(
        stream: &mut TcpStream,
        family: &str,
        log: &impl Fn(String),
        cleanup: CleanupNotice,
    ) -> Self {
        let frames = match stream.set_nonblocking(true) {
            Ok(()) => Some(StatusFrames {
                bytes: [0; FRAME_SIZE],
                filled: 0,
            }),
            Err(error) => {
                log(format!(
                    "{family} channel 1 monitoring could not start: {error}"
                ));
                None
            }
        };
        Self { frames, cleanup }
    }

    fn drain(
        &mut self,
        stream: &mut TcpStream,
        family: &str,
        log: &impl Fn(String),
        observe: &impl Fn(control::Snapshot),
    ) {
        if let Some(frames) = &mut self.frames
            && let Err(error) = frames.drain(stream, |frame| {
                if i32_at(frame, 0) == 3 {
                    observe(control::Snapshot::decode(frame));
                } else if let Some(alert) = super::Alert::decode(frame) {
                    log(format!("{family} {alert}"));
                    self.cleanup.record(alert);
                }
            })
        {
            self.frames = None;
            log(format!(
                "{family} channel 1 closed during acquisition: {error}"
            ));
        }
    }
    fn verify_prior_cleanup(
        &mut self,
        stream: &mut TcpStream,
        family: &str,
        log: &impl Fn(String),
        observe: &impl Fn(control::Snapshot),
        reservation: &mut WriteReservation,
    ) -> Result<()> {
        if self.cleanup.stop.is_some() {
            reservation.waiting_for_cleanup = !self.wait_ready(stream, family, log, observe, None);
            ensure!(
                !reservation.waiting_for_cleanup,
                "{family} is waiting for firmware cleanup (SYSTEM_READY)"
            );
            self.cleanup = CleanupNotice::default();
        }
        Ok(())
    }

    fn wait_ready(
        &mut self,
        stream: &mut TcpStream,
        family: &str,
        log: &impl Fn(String),
        observe: &impl Fn(control::Snapshot),
        expected: Option<Alert>,
    ) -> bool {
        let ready = |cleanup: &CleanupNotice| cleanup.is_ready(expected);
        if !ready(&self.cleanup) {
            log(format!(
                "{family} waiting for firmware cleanup (SYSTEM_READY)"
            ));
        }
        let deadline = self
            .cleanup
            .stop
            .filter(|(alert, _)| expected.is_none_or(|expected| *alert == expected))
            .map_or_else(
                || Instant::now() + ABORT_ACK_TIMEOUT,
                |(_, deadline)| deadline,
            );
        while !ready(&self.cleanup) && self.frames.is_some() && Instant::now() < deadline {
            self.drain(stream, family, log, observe);
            if !ready(&self.cleanup) && self.frames.is_some() {
                thread::sleep(RECEIVE_POLL);
            }
        }
        if !ready(&self.cleanup) {
            log(format!(
                "{family} cleanup was not confirmed by SYSTEM_READY; writes remain blocked"
            ));
        }
        ready(&self.cleanup)
    }
}

impl<F: Fn(String), S: Fn(control::Snapshot)> AcquisitionInput<'_, F, S> {
    fn drain_status(&mut self) {
        self.monitor
            .drain(&mut self.control.input, self.family, self.log, self.observe);
    }

    fn wait_ready(&mut self, terminal: Option<Alert>) -> bool {
        self.monitor.wait_ready(
            &mut self.control.input,
            self.family,
            self.log,
            self.observe,
            self.abort_sent.then_some(ABORT_NOTICE).or(terminal),
        )
    }
}

// Normal completion can leave the data stream open with no ENDDAT. Read one
// extra poll interval to see a late stop or the start of a split packet, then
// require a complete terminal frame only when the stream or channel 1 warrants it.
fn after_final_fid<F: Fn(String), S: Fn(control::Snapshot)>(
    buffered: &mut BufReader<&mut AcquisitionInput<'_, F, S>>,
    mut warn: impl FnMut(i32),
) -> Result<Option<(u32, u32)>> {
    let probe = Instant::now() + RECEIVE_POLL;
    let deadline = probe + ABORT_ACK_TIMEOUT;
    loop {
        buffered.get_mut().drain_status();
        let stopping =
            buffered.get_ref().abort_sent || buffered.get_ref().monitor.cleanup.stop.is_some();
        if !stopping && buffered.buffer().is_empty() {
            if Instant::now() >= probe {
                return Ok(None);
            }
            buffered.get_mut().terminal_deadline = Some(probe);
            let found = match buffered.fill_buf() {
                Ok(data) => !data.is_empty(),
                Err(error) if error.kind() == io::ErrorKind::TimedOut => false,
                Err(error) => return Err(error).context("Check for data after the last INOVA FID"),
            };
            buffered.get_mut().drain_status();
            if !found
                && !buffered.get_ref().abort_sent
                && buffered.get_ref().monitor.cleanup.stop.is_none()
            {
                return Ok(None);
            }
        }
        let reader = buffered.get_mut();
        let frame_deadline =
            stop_deadline(reader.abort_deadline, reader.monitor.cleanup.stop).unwrap_or(deadline);
        ensure!(
            Instant::now() < frame_deadline,
            "Timed out waiting for INOVA terminal status after the last FID"
        );
        reader.terminal_deadline = Some(deadline);
        let (done, error) = upload::end_status(&mut *buffered)?;
        if done != 14 {
            return Ok(Some((done, error)));
        }
        warn(error as i32);
    }
}

impl<F: Fn(String), S: Fn(control::Snapshot)> Read for AcquisitionInput<'_, F, S> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        loop {
            self.drain_status();
            if self.cancel.load(Ordering::Acquire)
                && !self.abort_sent
                && self.monitor.cleanup.stop.is_none()
            {
                abort_console(self.control, &mut self.abort_sent, self.log)
                    .map_err(io::Error::other)?;
                self.abort_deadline = Some(Instant::now() + ABORT_ACK_TIMEOUT);
            }
            if self
                .abort_deadline
                .is_some_and(|limit| Instant::now() >= limit)
            {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "The INOVA abort acknowledgement did not arrive",
                ));
            }
            if self
                .monitor
                .cleanup
                .stop
                .is_some_and(|(_, limit)| Instant::now() >= limit)
            {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "The console stopped without a terminal FID status",
                ));
            }
            if self.abort_deadline.is_none()
                && self.monitor.cleanup.stop.is_none()
                && self
                    .terminal_deadline
                    .is_some_and(|limit| Instant::now() >= limit)
            {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "The INOVA terminal frame after the last FID was incomplete",
                ));
            }
            match self.stream.read(bytes) {
                Err(error)
                    if matches!(
                        error.kind(),
                        io::ErrorKind::WouldBlock
                            | io::ErrorKind::TimedOut
                            | io::ErrorKind::Interrupted
                    ) =>
                {
                    continue;
                }
                result => return result,
            }
        }
    }
}

#[derive(Debug)]
struct AllocationError(String);

impl std::fmt::Display for AllocationError {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            out,
            "INOVA downlink rejected buffer allocation ({})",
            self.0
        )
    }
}

impl std::error::Error for AllocationError {}

struct Download(Channel);

impl Download {
    fn command(&mut self, command: &str) -> Result<Option<usize>> {
        let mut bytes = [0; 200];
        ensure!(
            command.len() < bytes.len(),
            "INOVA downlink command is too long"
        );
        bytes[..command.len()].copy_from_slice(command.as_bytes());
        self.0
            .output
            .write_all(&bytes)
            .with_context(|| format!("Send INOVA downlink command {command}"))?;
        self.reply()
            .with_context(|| format!("INOVA downlink command {command}"))
    }

    fn reply(&mut self) -> Result<Option<usize>> {
        let mut reply = [0; 10];
        read_exact_before(&mut self.0.input, &mut reply, Instant::now() + TIMEOUT)
            .context("Read INOVA downlink reply")?;
        let end = reply
            .iter()
            .position(|&byte| byte == 0)
            .unwrap_or(reply.len());
        let reply = std::str::from_utf8(&reply[..end]).context("Invalid INOVA downlink reply")?;
        let mut fields = reply.split_whitespace();
        let result = fields.next();
        if result == Some("2B") {
            return Err(AllocationError(reply.to_owned()).into());
        }
        ensure!(
            result == Some("OK"),
            "INOVA downlink rejected the operation ({reply})"
        );
        fields
            .next()
            .map(|value| value.parse::<usize>().context("Invalid INOVA buffer count"))
            .transpose()
    }

    fn dynamic(&mut self, name: &str, bytes: &[u8]) -> Result<()> {
        self.command(&format!("downLoad Dynamic {name} {} 1 0", bytes.len()))?;
        self.0
            .output
            .write_all(bytes)
            .with_context(|| format!("Send INOVA buffer {name}"))
    }

    fn tables(&mut self, label: &str, tables: &[Vec<u8>]) -> Result<()> {
        let width = tables
            .iter()
            .map(Vec::len)
            .max()
            .context("No INOVA tables")?;
        let available = self
            .command(&format!(
                "downLoad Tables {label} {width} {} 0",
                tables.len()
            ))?
            .context("INOVA table reply omitted the available buffers")?;
        ensure!(
            available >= tables.len(),
            "INOVA reports room for {available} of {} tables",
            tables.len()
        );
        for table in tables {
            self.0
                .output
                .write_all(&(table.len() as u32).to_be_bytes())?;
            self.0.output.write_all(table)?;
        }
        self.reply()
            .context("INOVA table download acknowledgement")?;
        Ok(())
    }

    fn terminal(&mut self, size: usize, event: u32) -> Result<()> {
        let mut payload = vec![0; size];
        payload[..4].copy_from_slice(&ACODE_STATUS.to_be_bytes());
        payload[4..8].copy_from_slice(&event.to_be_bytes());
        self.0
            .output
            .write_all(&payload)
            .context("Send INOVA terminal A-code block")
    }
}

fn read_asset(path: &Path, limit: u64) -> Result<Vec<u8>> {
    let file = File::open(path).with_context(|| format!("Open PSG artifact {}", path.display()))?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.len() > 0 && meta.len() <= limit,
        "Invalid size for PSG artifact {}",
        path.display()
    );
    let mut content = Vec::new();
    file.take(limit + 1).read_to_end(&mut content)?;
    ensure!(
        content.len() as u64 == meta.len(),
        "PSG artifact changed while reading {}",
        path.display()
    );
    Ok(content)
}

fn optional_asset(path: &Path) -> Result<Option<Vec<u8>>> {
    if path.try_exists()? {
        Ok(Some(read_asset(path, MAX_PROGRAM)?))
    } else {
        Ok(None)
    }
}

fn word(data: &[u8], pos: usize, endian: Endian) -> Result<u32> {
    Ok(endian.read(
        data.get(pos..pos + 4)
            .context("Truncated PSG header")?
            .try_into()
            .unwrap(),
    ))
}

fn decode_acodes(data: &[u8], count: usize, endian: Endian) -> Result<Vec<Vec<u8>>> {
    ensure!((1..=65535).contains(&count), "Invalid PSG A-code count");
    let mut blocks: Vec<Vec<u8>> = Vec::with_capacity(count);
    let mut references = [None; 64];
    let mut cursor = 0;
    let mut decoded = 0;
    for _ in 0..count {
        let size = word(data, cursor, endian)? as usize;
        let flags = word(data, cursor + 4, endian)?;
        let expanded = (flags >> 8) as usize;
        let slot = (flags & 63) as usize;
        cursor += 8;
        ensure!(
            size > 0 && (8..=MAX_BUFFER).contains(&expanded) && expanded.is_multiple_of(2),
            "Invalid PSG A-code sizes {size}/{expanded}"
        );
        let payload = data
            .get(cursor..cursor + size)
            .context("Truncated PSG A-code payload")?;
        cursor += size;
        decoded += expanded;
        ensure!(
            decoded as u64 <= MAX_PROGRAM,
            "Expanded PSG A-codes are too large"
        );
        let block = match flags & 192 {
            kind @ (0 | 64) => {
                ensure!(
                    size == expanded,
                    "Uncompressed PSG A-code size disagrees with its header"
                );
                if kind == 64 {
                    ensure!(
                        references[slot].is_none(),
                        "Duplicate PSG compression reference"
                    );
                    references[slot] = Some(blocks.len());
                }
                payload.to_vec()
            }
            128 => {
                let index: usize =
                    references[slot].context("PSG compressed A-code has no reference")?;
                decompress(payload, &blocks[index], expanded)?
            }
            _ => bail!("Unknown PSG A-code compression flag"),
        };
        ensure!(
            u16::from_be_bytes(block[..2].try_into().unwrap()) == ACODE_BUFFER,
            "PSG block has no INOVA A-code buffer marker"
        );
        blocks.push(block);
    }
    let max_size = blocks.iter().map(Vec::len).max().unwrap();
    // C PSG appends max_acode + 8 bytes for the old mmap sender.
    ensure!(
        data.len() - cursor <= max_size + 8,
        "Unexpected records after the declared PSG A-codes"
    );
    Ok(blocks)
}

fn decompress(stream: &[u8], reference: &[u8], expanded: usize) -> Result<Vec<u8>> {
    ensure!(
        reference.len() == expanded,
        "PSG compressed A-code disagrees with its reference"
    );
    let mut output = Vec::with_capacity(expanded);
    let mut data = stream.iter().copied();
    while let Some(byte) = data.next() {
        if byte == 0 {
            let length = usize::from(data.next().context("Missing PSG compressed run length")?);
            let run = reference
                .get(output.len()..output.len() + length)
                .context("PSG compression run exceeds its reference")?;
            output.extend_from_slice(run);
        } else {
            let other = reference
                .get(output.len())
                .context("PSG compression exceeds its reference")?;
            output.push(byte ^ other);
        }
    }
    ensure!(
        output.len() == expanded,
        "PSG decompression yielded the wrong length"
    );
    Ok(output)
}

fn decode_tables(data: &[u8], endian: Endian) -> Result<Vec<Vec<u8>>> {
    let count = word(data, 0, endian)? as usize;
    ensure!(
        (1..=4096).contains(&count) && (count + 1) * 4 <= data.len(),
        "Invalid PSG table count"
    );
    let mut start = word(data, 4, endian)? as usize;
    ensure!(
        start == (count + 1) * 4,
        "Unexpected start of PSG table payload"
    );
    let mut tables = Vec::with_capacity(count);
    for index in 1..=count {
        let end = if index == count {
            data.len()
        } else {
            word(data, (index + 1) * 4, endian)? as usize
        };
        let table = data
            .get(start..end)
            .filter(|table| (12..=MAX_BUFFER).contains(&table.len()))
            .context("Invalid PSG table size or offset")?;
        tables.push(table.to_vec());
        start = end;
    }
    Ok(tables)
}

pub(crate) fn buffer_label() -> String {
    let id = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    format!(
        "rn{:04x}{:08x}",
        std::process::id() & 0xffff,
        id.as_millis() as u32
    )
}

pub(crate) fn publish(staging: tempfile::TempDir, root: &Path, label: &str) -> Result<PathBuf> {
    let archive = root.join(format!("{label}.fid"));
    // Keep the complete staging directory available until all files are
    // durable and the unique final name has been reserved.
    fs::create_dir(&archive).context("Reserve the acquired VNMR archive name")?;
    if let Err(error) = fs::rename(staging.path(), &archive) {
        let _ = fs::remove_dir(&archive);
        let recoverable = staging.keep();
        return Err(error).with_context(|| {
            format!(
                "Publish native INOVA acquisition; data remain at {}",
                recoverable.display()
            )
        });
    }
    let _ = staging.keep();
    Ok(archive)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fid::Dataset;
    use std::net::TcpListener;

    const FIRST_CODE: [u8; 12] = [0x55, 0x4f, 0, 0, 0x37, 0, 0x42, 0, 0x19, 0, 0x13, 0];
    const SECOND_CODE: [u8; 12] = [0x55, 0x4f, 0, 0, 0x36, 0, 0x42, 0, 0x19, 0, 0x13, 0];

    struct Ports {
        read: TcpListener,
        write: TcpListener,
    }

    impl Ports {
        fn new() -> Self {
            Self {
                read: TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap(),
                write: TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap(),
            }
        }

        fn accept(&self, broker: &TcpListener, endpoint: u8) -> (TcpStream, TcpStream) {
            let mut request = broker.accept().unwrap().0;
            let request_bytes = fixed::<4>(&mut request);
            assert_eq!(&request_bytes, &[b'0' + endpoint, b',', b'1', 0]);
            let response = format!(
                "{endpoint},5,{},{}\0",
                self.read.local_addr().unwrap().port(),
                self.write.local_addr().unwrap().port()
            );
            request.write_all(response.as_bytes()).unwrap();
            let output = self.write.accept().unwrap().0;
            let input = self.read.accept().unwrap().0;
            input
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            output
                .set_write_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            (input, output)
        }
    }

    fn fixed<const N: usize>(stream: &mut TcpStream) -> [u8; N] {
        let mut bytes = [0; N];
        stream.read_exact(&mut bytes).unwrap();
        bytes
    }

    fn text(bytes: &[u8]) -> &str {
        let end = bytes
            .iter()
            .position(|&byte| byte == 0)
            .unwrap_or(bytes.len());
        assert!(bytes[end..].iter().all(|&value| value == 0));
        std::str::from_utf8(&bytes[..end]).unwrap()
    }

    fn reply(stream: &mut TcpStream, message: &str) {
        let mut frame = [0; 10];
        frame[..message.len()].copy_from_slice(message.as_bytes());
        stream.write_all(&frame).unwrap();
    }

    fn send_fid(stream: &mut impl Write, index: u32, done: u32, samples: [i16; 4]) {
        stream.write_all(b"UPLINK").unwrap();
        for word in [index, 0, 8, 8, 4, 8, 0, 0, 0, done, 0, 0_u32] {
            stream.write_all(&word.to_be_bytes()).unwrap();
        }
        for sample in samples {
            stream.write_all(&sample.to_be_bytes()).unwrap();
        }
    }

    fn send_end_status(stream: &mut impl Write, header: [u32; 12]) {
        stream.write_all(b"ENDDAT").unwrap();
        for word in header {
            stream.write_all(&word.to_be_bytes()).unwrap();
        }
    }

    fn encode_record(output: &mut Vec<u8>, bytes: &[u8], flags: u32, full_size: usize) {
        output.extend((bytes.len() as u32).to_le_bytes());
        output.extend((flags | ((full_size as u32) << 8)).to_le_bytes());
        output.extend(bytes);
    }

    fn test_program(folder: &Path) -> Program {
        let mut procpar = String::new();
        for (name, kind, value) in [("np", 1, "4"), ("arraydim", 1, "2"), ("dp", 2, "\"n\"")] {
            use std::fmt::Write as _;
            writeln!(
                procpar,
                "{name} 1 {kind} 50000 0 0 1 1 0 1 64\n1 {value}\n0"
            )
            .unwrap();
        }
        fs::write(folder.join("procpar"), procpar).unwrap();
        let mut code = Vec::new();
        let block_length = FIRST_CODE.len();
        encode_record(&mut code, &FIRST_CODE, 64, block_length);
        encode_record(&mut code, &[0, 4, 1, 0, 7], 128, block_length);
        code.extend([0; 20]);
        fs::write(folder.join("simulator.Code"), code).unwrap();
        let mut rtvar_words = vec![0_u32; PSG_RTVAR_WORDS];
        rtvar_words[..4].copy_from_slice(&[(PSG_RTVAR_WORDS - 2) as u32, RTVAR_BUFFER, 4, 8]);
        let variables = rtvar_words
            .into_iter()
            .flat_map(u32::to_be_bytes)
            .collect::<Vec<_>>();
        fs::write(folder.join("simulator.RTpars"), variables).unwrap();
        let mut tables = [1_u32, 8]
            .into_iter()
            .flat_map(u32::to_le_bytes)
            .collect::<Vec<_>>();
        tables.extend([0, 0, 0, 1, 0, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0, 42]);
        fs::write(folder.join("simulator.Tables"), tables).unwrap();
        fs::write(folder.join("simulator.RF"), [1, 2, 3, 4]).unwrap();
        Program::open_for(folder, ConsoleFamily::Inova).unwrap()
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Scenario {
        Complete,
        Abort,
        AbortFinalFid,
        AbortWithoutReady,
        Interrupted,
        DownloadError,
        FirmwareError,
        FirmwareErrorWithoutTerminal,
        SplitFinalTerminal,
        DelayedFinalTerminal,
        SplitFinalWarning,
        Busy,
        Reject,
    }

    impl Scenario {
        fn aborts(self) -> bool {
            matches!(
                self,
                Self::Abort | Self::AbortFinalFid | Self::AbortWithoutReady
            )
        }
    }

    fn send_alert(stream: &mut TcpStream, done: i32, event: i32) {
        stream.set_nodelay(true).unwrap();
        let mut message = [0; FRAME_SIZE];
        for (index, value) in [2, done, event].into_iter().enumerate() {
            message[index * 4..(index + 1) * 4].copy_from_slice(&value.to_be_bytes());
        }
        stream.write_all(&message[..7]).unwrap();
        stream.write_all(&message[7..]).unwrap();
    }

    fn simulate(
        broker: TcpListener,
        scenario: Scenario,
        after_first: mpsc::Sender<()>,
        allow_ready: mpsc::Receiver<()>,
    ) {
        let (mut exp_in, mut exp_out) = Ports::new().accept(&broker, 1);
        assert_eq!(text(&fixed::<512>(&mut exp_in)), "15\n");
        send_alert(&mut exp_out, 14, 107);
        if scenario == Scenario::AbortWithoutReady {
            send_alert(&mut exp_out, 90, 0);
        }
        let mut status = [0; 512];
        status[..4].copy_from_slice(&3_i32.to_be_bytes());
        let state = if scenario == Scenario::Busy {
            20
        } else {
            ACQ_IDLE
        };
        status[78..80].copy_from_slice(&state.to_be_bytes());
        exp_out.write_all(&status[..101]).unwrap();
        exp_out.write_all(&status[101..]).unwrap();
        if scenario == Scenario::Busy {
            assert_eq!(exp_in.read(&mut [0]).unwrap(), 0);
            broker.set_nonblocking(true).unwrap();
            assert_eq!(
                broker.accept().unwrap_err().kind(),
                io::ErrorKind::WouldBlock
            );
            return;
        }

        let (_fid_in, mut fid_out) = Ports::new().accept(&broker, 2);
        let (mut down_in, mut down_out) = Ports::new().accept(&broker, 3);
        assert_eq!(
            text(&fixed::<200>(&mut down_in)),
            "startExp none none 0 1 0"
        );
        reply(&mut down_out, "OK");
        let dynamic = fixed::<200>(&mut down_in);
        let fields: Vec<_> = text(&dynamic).split_whitespace().collect();
        assert_eq!(&fields[..2], ["downLoad", "Dynamic"]);
        let label = fields[2].strip_suffix("rtv").unwrap();
        assert_eq!(&fields[3..], [&(PSG_RTVAR_WORDS * 4).to_string(), "1", "0"]);
        if scenario == Scenario::Reject {
            reply(&mut down_out, "2B 0");
            assert_eq!(text(&fixed::<200>(&mut down_in)), "endExp none none 0 1 0");
            reply(&mut down_out, "OK");
            send_alert(&mut exp_out, 15, 201);
            send_alert(&mut exp_out, 90, 0);
            assert_eq!(exp_in.read(&mut [0]).unwrap(), 0);
            return;
        }
        reply(&mut down_out, "OK 64");
        let rtpars = fixed::<{ PSG_RTVAR_WORDS * 4 }>(&mut down_in);
        assert_eq!(word(&rtpars, 4, Endian::Big).unwrap(), RTVAR_BUFFER);
        assert_eq!(word(&rtpars, 8, Endian::Big).unwrap(), 4);
        assert_eq!(
            text(&fixed::<200>(&mut down_in)),
            format!("downLoad Tables {label} 16 1 0")
        );
        reply(&mut down_out, "OK 64");
        assert_eq!(fixed::<4>(&mut down_in), 16_u32.to_be_bytes());
        assert_eq!(fixed::<16>(&mut down_in)[15], 42);
        reply(&mut down_out, "OK");
        assert_eq!(
            text(&fixed::<200>(&mut down_in)),
            format!("downLoad Dynamic {label}wf 4 1 0")
        );
        reply(&mut down_out, "OK 64");
        assert_eq!(fixed::<4>(&mut down_in), [1, 2, 3, 4]);
        assert_eq!(
            text(&fixed::<200>(&mut down_in)),
            format!("downLoad Fixed {label} 12 3 0")
        );
        reply(&mut down_out, "OK 64");
        assert_eq!(
            text(&fixed::<512>(&mut exp_in)),
            format!("3\nPARSE_ACODE {label}, 2, 1, 0;")
        );
        if scenario == Scenario::DownloadError {
            send_alert(&mut exp_out, 15, 201);
            after_first.send(()).unwrap();
            // The notice travels on channel 1 while A-codes travel on
            // channel 3. Allow any ordered buffers already in flight when
            // the fragmented notice becomes readable on the client.
            let mut terminal = fixed::<12>(&mut down_in);
            let mut sent = 0;
            for code in [FIRST_CODE, SECOND_CODE] {
                if terminal != code {
                    break;
                }
                sent += 1;
                terminal = fixed::<12>(&mut down_in);
            }
            assert_eq!(&terminal[..4], &ACODE_STATUS.to_be_bytes());
            let status = word(&terminal, 4, Endian::Big).unwrap();
            assert!(
                status == DOWNLOAD_ABORTED || sent == 2 && status == DOWNLOAD_COMPLETE,
                "unexpected terminal {status} after {sent} A-code buffers"
            );
            send_end_status(&mut fid_out, [0, 0, 0, 0, 0, 0, 0, 0, 0, 15, 201, 0]);
            send_alert(&mut exp_out, 90, 0);
            assert_eq!(exp_in.read(&mut [0]).unwrap(), 0);
            return;
        }
        assert_eq!(fixed::<12>(&mut down_in), FIRST_CODE);
        assert_eq!(fixed::<12>(&mut down_in), SECOND_CODE);
        let terminal = fixed::<12>(&mut down_in);
        assert_eq!(&terminal[..4], &ACODE_STATUS.to_be_bytes());
        assert_eq!(&terminal[4..8], &DOWNLOAD_COMPLETE.to_be_bytes());
        send_fid(&mut fid_out, 1, 12, [-3, 0, 1, 2]);
        send_end_status(&mut fid_out, [1, 0, 8, 8, 4, 8, 0, 0, 0, 14, 103, 0]);
        send_fid(&mut fid_out, 1, 11, [-6, 7, 8, 9]);
        if scenario.aborts() {
            after_first.send(()).unwrap();
            assert_eq!(text(&fixed::<512>(&mut exp_in)), "4\n");
            if scenario == Scenario::AbortFinalFid {
                // An earlier hard stop finished while our abort was already
                // in flight. Its ready message belongs to that earlier stop.
                send_alert(&mut exp_out, 15, 201);
                send_alert(&mut exp_out, 90, 0);
            } else {
                if scenario == Scenario::AbortWithoutReady {
                    send_alert(&mut exp_out, 90, 0);
                }
                send_alert(&mut exp_out, 16, 16);
            }
            if scenario == Scenario::Abort {
                send_alert(&mut exp_out, 90, 0);
            } else if scenario == Scenario::AbortWithoutReady {
                send_alert(&mut exp_out, 90, 1);
            }
            send_end_status(&mut fid_out, [2, 0, 8, 8, 4, 8, 0, 0, 0, 14, 104, 0]);
            let mut terminal = Vec::new();
            if scenario == Scenario::AbortFinalFid {
                send_fid(&mut terminal, 2, 11, [9, 8, 7, -6]);
            }
            send_end_status(&mut terminal, [0, 0, 0, 0, 0, 0, 0, 0, 0, 16, 16, 0]);
            fid_out.write_all(&terminal).unwrap();
            if scenario == Scenario::AbortFinalFid {
                allow_ready.recv_timeout(Duration::from_secs(5)).unwrap();
                send_alert(&mut exp_out, 16, 16);
                send_alert(&mut exp_out, 90, 0);
            }
        } else if matches!(
            scenario,
            Scenario::FirmwareError | Scenario::FirmwareErrorWithoutTerminal
        ) {
            send_alert(&mut exp_out, 14, 303);
            send_alert(&mut exp_out, 15, 201);
            send_alert(&mut exp_out, 90, 0);
            if scenario == Scenario::FirmwareError {
                send_end_status(&mut fid_out, [0, 0, 0, 0, 0, 0, 0, 0, 0, 15, 201, 0]);
            } else {
                fid_out.shutdown(std::net::Shutdown::Write).unwrap();
            }
            assert_eq!(exp_in.read(&mut [0]).unwrap(), 0);
        } else if matches!(
            scenario,
            Scenario::SplitFinalTerminal
                | Scenario::DelayedFinalTerminal
                | Scenario::SplitFinalWarning
        ) {
            let mut mixed = Vec::new();
            send_fid(&mut mixed, 2, 11, [9, 8, 7, -6]);
            if scenario == Scenario::SplitFinalTerminal {
                for _ in 0..1025 {
                    send_end_status(&mut mixed, [2, 0, 8, 8, 4, 8, 0, 0, 0, 14, 106, 0]);
                }
            }
            let mut terminal = Vec::new();
            let (done, error) = if scenario == Scenario::SplitFinalWarning {
                (14, 105)
            } else {
                (15, 201)
            };
            send_end_status(&mut terminal, [0, 0, 0, 0, 0, 0, 0, 0, 0, done, error, 0]);
            let split = if scenario == Scenario::DelayedFinalTerminal {
                0
            } else {
                2
            };
            mixed.extend_from_slice(&terminal[..split]);
            fid_out.write_all(&mixed).unwrap();
            if split == 0 {
                thread::sleep(Duration::from_millis(50));
            } else {
                thread::sleep(Duration::from_millis(250));
            }
            if scenario == Scenario::SplitFinalWarning {
                fid_out.write_all(&terminal[split..]).unwrap();
            } else {
                // Another stop and its ready reach channel 1 first.
                send_alert(&mut exp_out, 15, 200);
                send_alert(&mut exp_out, 90, 0);
                fid_out.write_all(&terminal[split..]).unwrap();
                allow_ready.recv_timeout(Duration::from_secs(5)).unwrap();
                send_alert(&mut exp_out, 15, 201);
                send_alert(&mut exp_out, 90, 0);
            }
            assert_eq!(exp_in.read(&mut [0]).unwrap(), 0);
        } else if scenario == Scenario::Interrupted {
            fid_out.write_all(b"UPLINK").unwrap();
            for word in [2, 0, 8, 8, 4, 8, 0, 0, 0, 11, 0, 0_u32] {
                fid_out.write_all(&word.to_be_bytes()).unwrap();
            }
            fid_out.write_all(&9_i16.to_be_bytes()).unwrap();
            fid_out.shutdown(std::net::Shutdown::Write).unwrap();
            assert_eq!(text(&fixed::<512>(&mut exp_in)), "4\n");
            send_alert(&mut exp_out, 16, 16);
            send_alert(&mut exp_out, 90, 0);
        } else {
            send_alert(&mut exp_out, 13, 201);
            send_alert(&mut exp_out, 14, 201);
            send_fid(&mut fid_out, 2, 11, [9, 8, 7, -6]);
            assert_eq!(exp_in.read(&mut [0]).unwrap(), 0);
        }
        if scenario == Scenario::AbortFinalFid {
            simulate(
                broker,
                Scenario::Complete,
                mpsc::channel().0,
                mpsc::channel().1,
            );
        }
    }

    fn run_scenario(scenario: Scenario) {
        let bundle = tempfile::tempdir().unwrap();
        let program = test_program(bundle.path());
        let destination = tempfile::tempdir().unwrap();
        let broker = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = broker.local_addr().unwrap();
        let (first_tx, first_rx) = mpsc::channel();
        let (allow_ready, ready_gate) = mpsc::channel();
        let simulator = thread::spawn(move || simulate(broker, scenario, first_tx, ready_gate));
        let first_rx = std::sync::Mutex::new(first_rx);
        let cancel = AtomicBool::new(false);
        let cancellation = &cancel;
        let warnings = std::sync::Mutex::new(Vec::new());
        let warning_summary = std::sync::Mutex::new(Vec::new());
        let notices = std::sync::Mutex::new(Vec::new());
        let (waiting_tx, waiting_rx) = mpsc::channel();
        let log = |line: String| {
            if matches!(
                scenario,
                Scenario::AbortFinalFid
                    | Scenario::SplitFinalTerminal
                    | Scenario::DelayedFinalTerminal
            ) && line.contains("waiting for firmware cleanup")
            {
                waiting_tx.send(()).unwrap();
            }

            if scenario == Scenario::DownloadError && line.contains("requested PARSE_ACODE") {
                first_rx
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(3))
                    .unwrap();
            }
            if let Some(code) = line.strip_prefix("INOVA warning ") {
                warnings.lock().unwrap().push(code.parse::<u32>().unwrap());
            }
            if line.ends_with("additional warnings omitted") {
                warning_summary.lock().unwrap().push(line.clone());
            }
            if line.contains("channel 1 ") {
                notices.lock().unwrap().push(line);
            }
        };
        let result = thread::scope(|scope| {
            let run = scope
                .spawn(|| program.run(address, destination.path(), cancellation, &log, &|_| {}));
            if scenario.aborts() {
                first_rx
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(8))
                    .unwrap();
                cancel.store(true, Ordering::Release);
            }
            if matches!(
                scenario,
                Scenario::AbortFinalFid
                    | Scenario::SplitFinalTerminal
                    | Scenario::DelayedFinalTerminal
            ) {
                waiting_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                let retry = program.run(
                    address,
                    destination.path(),
                    &AtomicBool::new(false),
                    &|_| {},
                    &|_| {},
                );
                assert!(
                    retry
                        .err()
                        .unwrap()
                        .to_string()
                        .contains("waiting for firmware cleanup")
                );
                let write = control::run_at(
                    address,
                    control::Request::Set {
                        updates: vec![("lock".into(), crate::magic::Value::Text("on".into()))],
                        confirm: true,
                    },
                    bundle.path(),
                    None,
                    None,
                    5_000,
                );
                assert!(
                    write
                        .err()
                        .unwrap()
                        .to_string()
                        .contains("waiting for firmware cleanup")
                );
                allow_ready.send(()).unwrap();
            }
            let result = run.join().unwrap();
            if scenario == Scenario::AbortFinalFid {
                let next = program
                    .run(
                        address,
                        destination.path(),
                        &AtomicBool::new(false),
                        &|_| {},
                        &|_| {},
                    )
                    .unwrap();
                assert!(!next.failed);
                assert_eq!(
                    Dataset::open(&next.archive.unwrap())
                        .unwrap()
                        .header
                        .trace_count(),
                    2
                );
            }
            result
        });
        simulator.join().unwrap();
        let notices = notices.into_inner().unwrap().join("\n");
        assert!(notices.contains("warning (done 14, event 107)"));
        let expected_with_burst = [103].into_iter().chain([106; 31]).collect::<Vec<_>>();
        let summary = warning_summary.into_inner().unwrap();
        if scenario == Scenario::SplitFinalTerminal {
            assert_eq!(summary, ["INOVA 994 additional warnings omitted"]);
        } else {
            assert!(summary.is_empty());
        }
        assert_eq!(
            warnings.into_inner().unwrap(),
            match scenario {
                Scenario::Abort | Scenario::AbortFinalFid | Scenario::AbortWithoutReady =>
                    &[103, 104][..],
                Scenario::Complete
                | Scenario::Interrupted
                | Scenario::FirmwareError
                | Scenario::FirmwareErrorWithoutTerminal
                | Scenario::DelayedFinalTerminal => &[103],
                Scenario::SplitFinalTerminal => &expected_with_burst,
                Scenario::SplitFinalWarning => &[103, 105],
                Scenario::Busy | Scenario::Reject | Scenario::DownloadError => &[],
            }
        );
        match scenario {
            Scenario::Complete
            | Scenario::SplitFinalWarning
            | Scenario::Abort
            | Scenario::AbortFinalFid
            | Scenario::AbortWithoutReady => {
                let result = result.unwrap();
                assert_eq!(result.failed, scenario == Scenario::AbortWithoutReady);
                assert!(result.message.contains(if scenario.aborts() {
                    "confirmed abort"
                } else {
                    "complete"
                }));
                let dataset = Dataset::open(&result.archive.unwrap()).unwrap();
                assert_eq!(
                    dataset.header.trace_count(),
                    if matches!(scenario, Scenario::Abort | Scenario::AbortWithoutReady) {
                        1
                    } else {
                        2
                    }
                );
                let trace = dataset.trace(0).unwrap();
                assert_eq!(trace.transients, 8);
                assert_eq!(trace.points[0].re, -6.0);
                if scenario == Scenario::AbortWithoutReady {
                    assert!(result.message.contains("Writes remain blocked"));
                    let retry = program.run(
                        address,
                        destination.path(),
                        &AtomicBool::new(false),
                        &|_| {},
                        &|_| {},
                    );
                    assert!(
                        retry
                            .err()
                            .unwrap()
                            .to_string()
                            .contains("waiting for firmware cleanup")
                    );
                    super::super::WRITE_RESERVATIONS
                        .lock()
                        .unwrap()
                        .remove(&address);
                } else {
                    assert!(WriteReservation::acquire(address).is_ok());
                }
                if scenario == Scenario::Complete {
                    assert_eq!(dataset.trace(1).unwrap().points[0].re, 9.0);
                    assert!(
                        notices.contains("soft error (done 13, event 201)"),
                        "{notices}"
                    );
                    assert!(
                        notices.contains("warning (done 14, event 201)"),
                        "{notices}"
                    );
                }
            }
            Scenario::Interrupted => {
                let result = result.unwrap();
                assert!(result.failed);
                assert!(result.message.contains("Recovered 1 complete FIDs"));
                assert!(result.message.contains("Truncated INOVA FID 2"));
                let archive = result.archive.unwrap();
                let dataset = Dataset::open(&archive).unwrap();
                assert_eq!(dataset.header.trace_count(), 1);
                assert_eq!(dataset.trace(0).unwrap().points[0].re, -6.0);
                assert_eq!(
                    fs::metadata(archive.join("fid")).unwrap().len(),
                    32 + 28 + 8
                );
            }
            Scenario::FirmwareError | Scenario::FirmwareErrorWithoutTerminal => {
                let result = result.unwrap();
                assert!(result.failed);
                assert!(
                    notices.contains("warning (done 14, event 303)"),
                    "{notices}"
                );
                assert!(
                    notices.contains("hard error (done 15, event 201)"),
                    "{notices}"
                );
                assert!(
                    notices.contains("system ready (done 90, event 0)"),
                    "{notices}"
                );
                assert!(
                    result
                        .message
                        .contains(if scenario == Scenario::FirmwareError {
                            "done code 15, error 201"
                        } else {
                            "no terminal FID status was received"
                        })
                );
                let dataset = Dataset::open(&result.archive.unwrap()).unwrap();
                assert_eq!(dataset.header.trace_count(), 1);
                assert_eq!(dataset.trace(0).unwrap().points[0].re, -6.0);
            }
            Scenario::SplitFinalTerminal | Scenario::DelayedFinalTerminal => {
                let result = result.unwrap();
                assert!(result.failed);
                assert!(
                    result.message.contains("done code 15, error 201"),
                    "{}",
                    result.message
                );
                assert!(
                    !result.message.contains("cleanup unconfirmed"),
                    "{}",
                    result.message
                );
                let dataset = Dataset::open(&result.archive.unwrap()).unwrap();
                assert_eq!(dataset.header.trace_count(), 2);
                assert_eq!(dataset.trace(1).unwrap().points[0].re, 9.0);
            }
            Scenario::DownloadError => {
                let result = result.unwrap();
                assert!(result.failed);
                assert!(result.message.contains("done code 15, error 201"));
                assert!(result.archive.is_none());
            }
            Scenario::Busy | Scenario::Reject => {
                let error = format!("{:#}", result.err().unwrap());
                assert!(error.contains(if scenario == Scenario::Busy {
                    "not idle"
                } else {
                    "2B 0"
                }));
                assert_eq!(fs::read_dir(destination.path()).unwrap().count(), 0);
            }
        }
        // Ephemeral ports can be reassigned across independent fixture runs.
        super::super::WRITE_RESERVATIONS
            .lock()
            .unwrap()
            .remove(&address);
    }

    #[test]
    fn truncated_preflight_status_keeps_observed_firmware_cleanup_reserved() {
        for hardware_first in [false, true] {
            let bundle = tempfile::tempdir().unwrap();
            let program = test_program(bundle.path());
            let destination = tempfile::tempdir().unwrap();
            let broker = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
            let address = broker.local_addr().unwrap();
            let simulator = thread::spawn(move || {
                let (mut input, mut output) = Ports::new().accept(&broker, 1);
                let frame = fixed::<512>(&mut input);
                assert_eq!(
                    text(&frame),
                    if hardware_first { "14\n2\n11" } else { "15\n" }
                );
                send_alert(&mut output, 15, 201);
                output.write_all(&3_i32.to_be_bytes()).unwrap();
                output.shutdown(std::net::Shutdown::Write).unwrap();
            });
            let go = || {
                program.run(
                    address,
                    destination.path(),
                    &AtomicBool::new(false),
                    &|_| {},
                    &|_| {},
                )
            };
            let set = || {
                control::run_at(
                    address,
                    control::Request::Set {
                        updates: vec![("lock".into(), crate::magic::Value::Text("on".into()))],
                        confirm: true,
                    },
                    bundle.path(),
                    None,
                    None,
                    5_000,
                )
            };
            if hardware_first {
                let failure = set().err().unwrap();
                assert!(
                    format!("{failure:#}").contains("waiting for firmware cleanup"),
                    "{failure:#}"
                );
            } else {
                let failure = go().err().unwrap();
                assert!(
                    format!("{failure:#}").contains("waiting for firmware cleanup"),
                    "{failure:#}"
                );
            }
            simulator.join().unwrap();
            for failure in [go().err().unwrap(), set().err().unwrap()] {
                assert!(
                    format!("{failure:#}").contains("waiting for firmware cleanup"),
                    "{failure:#}"
                );
            }
            super::super::WRITE_RESERVATIONS
                .lock()
                .unwrap()
                .remove(&address);
        }
    }

    #[test]
    fn abort_waits_for_ready_after_a_coalesced_final_fid_and_terminal_status() {
        run_scenario(Scenario::AbortFinalFid);
    }

    #[test]
    fn split_final_terminal_requires_its_matching_cleanup_and_keeps_both_fids() {
        run_scenario(Scenario::SplitFinalTerminal);
        run_scenario(Scenario::DelayedFinalTerminal);
    }

    #[test]
    fn split_warning_after_the_final_fid_keeps_success() {
        run_scenario(Scenario::SplitFinalWarning);
    }

    #[test]
    fn terminal_warning_budget_does_not_shorten_acknowledgement() {
        let warning_limit = Instant::now();
        let stop_limit = warning_limit + ABORT_ACK_TIMEOUT - RECEIVE_POLL;
        let abort_limit = warning_limit + ABORT_ACK_TIMEOUT;
        let pick = |abort, stop| stop_deadline(abort, stop).unwrap_or(warning_limit);
        assert_eq!(pick(None, None), warning_limit);
        assert_eq!(pick(Some(abort_limit), None), abort_limit);
        assert_eq!(pick(None, Some((ABORT_NOTICE, stop_limit))), stop_limit);
        assert_eq!(
            pick(Some(abort_limit), Some((ABORT_NOTICE, stop_limit))),
            stop_limit
        );
    }

    #[test]
    fn stale_or_malformed_ready_does_not_release_a_stopped_console() {
        run_scenario(Scenario::AbortWithoutReady);
    }

    #[test]
    fn go_sends_the_psg_buffers_and_saves_the_returned_fids() {
        run_scenario(Scenario::Complete);
    }

    #[test]
    fn firmware_alerts_preserve_data_and_do_not_substitute_for_terminal_fid_status() {
        run_scenario(Scenario::FirmwareError);
        run_scenario(Scenario::FirmwareErrorWithoutTerminal);
        run_scenario(Scenario::DownloadError);
    }

    #[test]
    fn aa_waits_for_firmware_abort_and_keeps_complete_fids() {
        run_scenario(Scenario::Abort);
    }

    #[test]
    fn interrupted_acquisition_preserves_complete_fids_and_reports_failure() {
        run_scenario(Scenario::Interrupted);
    }

    #[test]
    fn busy_or_rejected_go_keeps_the_parser_idle() {
        run_scenario(Scenario::Busy);
        run_scenario(Scenario::Reject);
    }

    #[test]
    fn saved_s2pul_compiles_edits_and_acquires_without_a_bundle() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/inova");
        let changes = [
            ("d1", 1.25),
            ("d2", 0.0),
            ("p1", 0.0),
            ("pw", 11.11),
            ("rof1", 7.5),
            ("rof2", 24.875),
            ("pad", 0.1),
        ]
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect();
        let source = root.join("s2pul.par/procpar");
        let program = Program::from_experiment(
            ConsoleFamily::Inova,
            &source,
            &root,
            &root.join("global"),
            changes,
            [],
        )
        .unwrap();
        let golden = tempfile::tempdir().unwrap();
        fs::write(golden.path().join("procpar"), &program.procpar).unwrap();
        for asset in ["run.Code", "run.RTpars"] {
            fs::copy(root.join("timings").join(asset), golden.path().join(asset)).unwrap();
        }
        fs::copy(
            root.join("base/run.Tables"),
            golden.path().join("run.Tables"),
        )
        .unwrap();
        let expected = Program::open_for(golden.path(), ConsoleFamily::Inova).unwrap();
        let (_destination, dataset) = acquire_reference(program, expected, false);
        let dataset = dataset.unwrap();
        assert_eq!(dataset.trace(0).unwrap().points[0].re, 42.0);
        assert_eq!(dataset.params.number("d1"), Some(1.25));
        assert_eq!(dataset.params.number("pw"), Some(11.11));
        assert_eq!(Parameters::open(&source).unwrap().number("d1"), Some(0.5));
    }

    #[test]
    fn confirmed_lock_settings_are_compiled_without_editing_the_site_file() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/inova");
        let settings = root.join("global");
        let before = fs::read(&settings).unwrap();
        let program = Program::from_experiment(
            ConsoleFamily::Inova,
            &root.join("s2pul.par/procpar"),
            &root,
            &settings,
            BTreeMap::from([("lockpower".into(), 34.0), ("z0".into(), -100.0)]),
            [],
        )
        .unwrap();
        assert!(program.acodes[0].windows(6).any(|window| {
            window
                == [
                    405u16.to_be_bytes(),
                    1u16.to_be_bytes(),
                    34u16.to_be_bytes(),
                ]
                .concat()
        }));
        assert!(program.acodes[0].windows(8).any(|window| {
            window
                == [
                    414u16.to_be_bytes(),
                    2u16.to_be_bytes(),
                    9u16.to_be_bytes(),
                    (-100i16).to_be_bytes(),
                ]
                .concat()
        }));
        assert_eq!(fs::read(&settings).unwrap(), before);
    }

    #[test]
    fn saved_cosy_compiles_acquires_and_processes_without_a_bundle() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/inova");
        for name in [
            "COSY.par",
            "COSY-gradient.par",
            "COSY-explicit-d2.par",
            "COSY-oncarrier.par",
            "COSY-offset.par",
            "COSY-cpmg.par",
            "COSY-rf2-preparation.par",
            "COSY-pts-step.par",
        ] {
            let fixture = root.join(name);
            let program = Program::from_experiment(
                ConsoleFamily::Inova,
                &fixture.join("procpar"),
                &root,
                &root.join("global"),
                BTreeMap::new(),
                [],
            )
            .unwrap();
            let expected = Program::open_for(&fixture, ConsoleFamily::Inova).unwrap();
            for (native, original) in program.acodes.iter().zip(&expected.acodes) {
                assert_eq!(native.len(), original.len(), "{name} A-code size");
                assert_eq!(
                    native.iter().zip(original).position(|(a, b)| a != b),
                    None,
                    "{name} A-code differs from C PSG"
                );
            }
            let (_destination, dataset) = acquire_reference(program, expected, false);
            let dataset = dataset.unwrap();
            assert_eq!(dataset.header.trace_count(), 3);
            assert_eq!(dataset.params.number("ni"), Some(3.0));
            for index in 0..3 {
                assert_eq!(
                    dataset.trace(index).unwrap().points[0].re,
                    42.0 + index as f32
                );
            }
            let spectrum = crate::two_d::transform(
                &dataset,
                &dataset.params,
                &crate::two_d::Options::default(),
            )
            .unwrap();
            assert!(spectrum.f1.count >= 3);
            assert!(spectrum.f2.count >= 64);
        }
    }

    #[test]
    fn aa_waits_for_inova_during_cosy_with_an_rf_preparation() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/inova");
        let fixture = root.join("COSY-rf2-preparation.par");
        let saved = tempfile::tempdir().unwrap();
        let source = saved.path().join("procpar");
        let mut parameters = fs::read(fixture.join("procpar")).unwrap();
        for flag in ["satmode", "cpmgflg"] {
            parameters =
                apply_scalar_overrides(parameters, &BTreeMap::new(), Some((flag, "n"))).unwrap();
        }
        fs::write(&source, parameters).unwrap();
        let program = Program::from_experiment(
            ConsoleFamily::Inova,
            &source,
            &root,
            &root.join("global"),
            BTreeMap::new(),
            [("satmode", "yn"), ("cpmgflg", "y")],
        )
        .unwrap();
        let expected = Program::open_for(&fixture, ConsoleFamily::Inova).unwrap();
        let (_destination, dataset) = acquire_reference(program, expected, true);
        let dataset = dataset.unwrap();
        assert_eq!(dataset.header.trace_count(), 1);
        assert_eq!(dataset.trace(0).unwrap().points[0].re, 42.0);
    }

    #[test]
    fn saved_custom_and_carbon_experiments_acquire_without_bundles() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/inova");
        for (name, sequence, nucleus) in [
            ("hostecho.par", "hostecho", "H1"),
            ("hostshape.par", "hostshape", "H1"),
            ("13C-direct.par", "s2pul", "C13"),
            ("13C-cw.par", "s2pul", "C13"),
            ("13C-programmed.par", "s2pul", "C13"),
            ("hostshape-decoupled.par", "hostshape", "C13"),
        ] {
            let fixture = root.join(name);
            let program = Program::from_experiment(
                ConsoleFamily::Inova,
                &fixture.join("procpar"),
                &root,
                &root.join("global"),
                BTreeMap::new(),
                [],
            )
            .unwrap();
            let expected = Program::open_for(&fixture, ConsoleFamily::Inova).unwrap();
            let (_destination, dataset) = acquire_reference(program, expected, false);
            let dataset = dataset.unwrap();
            assert_eq!(dataset.header.trace_count(), 1);
            assert_eq!(dataset.params.text("seqfil"), Some(sequence));
            assert_eq!(dataset.params.text("tn"), Some(nucleus));
        }
    }

    #[test]
    fn mercury_vx_acquires_from_original_kpsg_bundle() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mercury");
        for (name, code_bytes) in [("s2pul.par", 1690), ("native/carbon-precision.par", 1516)] {
            let fixture = root.join(name);
            assert!(Program::open_for(&fixture, ConsoleFamily::Inova).is_err());
            let program = Program::open_for(&fixture, ConsoleFamily::Mercury).unwrap();
            let procpar = fs::read(fixture.join("procpar")).unwrap();
            let code = fs::read(fixture.join("run.Code")).unwrap();
            let tables = fs::read(fixture.join("run.Tables")).unwrap();
            let rtpars = fs::read(fixture.join("run.RTpars")).unwrap();
            assert_eq!(rtpars[172..176], 4_u32.to_be_bytes());
            assert_eq!(tables.len(), 116);
            // These original fixtures are uncompressed, with the 8-byte
            // .Code record header and two 52-byte tables at offsets 12 and 64.
            let expected = Program {
                console: ConsoleFamily::Mercury,
                procpar: procpar.clone(),
                layout: upload::Layout::from_mercury_parameters(
                    &Parameters::load_bytes(&procpar).unwrap(),
                )
                .unwrap(),
                acodes: vec![code[8..8 + code_bytes].to_vec()],
                rtpars,
                tables: vec![tables[12..64].to_vec(), tables[64..116].to_vec()],
                waveform: None,
                buffer_size: code_bytes,
            };
            let (_destination, dataset) = acquire_reference(program, expected, false);
            let dataset = dataset.unwrap();
            assert_eq!(dataset.parameter_bytes.as_deref(), Some(procpar.as_slice()));
            check_mercury_samples(&dataset);
        }
    }

    fn check_mercury_samples(dataset: &Dataset) {
        assert_eq!(dataset.header.trace_count(), 1);
        let samples = &dataset.trace(0).unwrap().points;
        assert_eq!((samples[0].re, samples[0].im), (42.0, -70_000.0));
        let bytes = fs::read(&dataset.data_path).unwrap();
        assert_eq!(bytes[12..16], 4_u32.to_be_bytes());
        assert_eq!(bytes[26..28], 0x0045_u16.to_be_bytes());
        assert_eq!(bytes[64..68], (-70_000_i32).to_be_bytes());
    }

    #[test]
    fn mercury_band_routing_uses_saved_frequencies() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mercury/native");
        let temp = tempfile::tempdir().unwrap();
        let input = temp.path().join("procpar");
        for (fixture, bands) in [
            ("base.par", [Some("hl"), Some("hc"), None]),
            ("carbon-direct.par", [Some("hh"), Some("hl"), None]),
        ] {
            let original = Program::open_for(&root.join(fixture), ConsoleFamily::Mercury).unwrap();
            for band in bands {
                let bytes = if let Some(band) = band {
                    apply_scalar_overrides(
                        original.procpar.clone(),
                        &BTreeMap::new(),
                        Some(("rfband", band)),
                    )
                    .unwrap()
                } else {
                    crate::fid::overlay_archive_records(&[], &original.procpar, |name, _| {
                        name != "rfband"
                    })
                    .unwrap()
                };
                fs::write(&input, bytes).unwrap();
                let compiled = Program::from_experiment(
                    ConsoleFamily::Mercury,
                    &input,
                    &root,
                    &root.join("global"),
                    BTreeMap::new(),
                    [],
                )
                .unwrap();
                assert_eq!(compiled.acodes, original.acodes, "{fixture} {band:?}");
                assert_eq!(compiled.rtpars, original.rtpars, "{fixture} {band:?}");
                assert_eq!(compiled.tables, original.tables, "{fixture} {band:?}");
                assert_eq!(
                    Parameters::load_bytes(&compiled.procpar)
                        .unwrap()
                        .text("rfband"),
                    band
                );
            }
        }
        let unsupported = root.join("base.par/procpar");
        let error = Program::from_experiment(
            ConsoleFamily::Mercury,
            &unsupported,
            &root,
            &root.join("global"),
            BTreeMap::from([("dfrq".into(), 299.95)]),
            [],
        )
        .err()
        .unwrap();
        assert!(
            format!("{error:#}").contains("requires calibrated high/low"),
            "{error:#}"
        );
    }

    #[test]
    fn mercury_s2pul_compiles_acquires_and_aborts_without_a_bundle() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mercury/native");
        for name in [
            "base.par",
            "timing.par",
            "power.par",
            "receiver.par",
            "carrier.par",
            "fixed-gain.par",
            "carbon-direct.par",
            "carbon-timing.par",
            "carbon-precision.par",
        ] {
            let fixture = root.join(name);
            let program = Program::from_experiment(
                ConsoleFamily::Mercury,
                &fixture.join("procpar"),
                &root,
                &root.join("global"),
                BTreeMap::new(),
                [],
            )
            .unwrap_or_else(|error| panic!("{name}: {error:#}"));
            let expected = Program::open_for(&fixture, ConsoleFamily::Mercury).unwrap();
            let original_params = Parameters::load_bytes(&expected.procpar).unwrap();
            let received = &program.acodes[0];
            let original = &expected.acodes[0];
            assert_eq!(program.rtpars, expected.rtpars, "{name} RTparams");
            assert_eq!(program.tables, expected.tables, "{name} tables");
            if let Some(offset) = received.iter().zip(original).position(|(x, y)| x != y) {
                let start = offset.saturating_sub(8) & !1;
                let end = (offset + 9).min(received.len()).min(original.len());
                panic!(
                    "{name} A-code byte {offset}, actual {:02x?}, original {:02x?}",
                    &received[start..end],
                    &original[start..end]
                );
            }
            assert_eq!(received.len(), original.len(), "{name} A-code length");
            let (_destination, dataset) = acquire_reference(program, expected, false);
            let dataset = dataset.unwrap();
            check_mercury_samples(&dataset);
            assert_eq!(
                dataset.params.text("dp"),
                original_params.text("dp"),
                "{name}"
            );
        }
        let fixture = root.join("fixed-gain.par");
        let program = Program::from_experiment(
            ConsoleFamily::Mercury,
            &fixture.join("procpar"),
            &root,
            &root.join("global"),
            BTreeMap::new(),
            [],
        )
        .unwrap();
        let expected = Program::open_for(&fixture, ConsoleFamily::Mercury).unwrap();
        let (_destination, dataset) = acquire_reference(program, expected, true);
        assert!(dataset.is_none());
    }

    #[test]
    fn mercury_cosy_compiles_acquires_and_aborts_without_a_bundle() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mercury/native");
        for (name, abort) in [
            ("cosy-indirect.par", false),
            ("cosy-explicit.par", true),
            ("cosy-carbon.par", false),
        ] {
            let fixture = root.join(name);
            let program = Program::from_experiment(
                ConsoleFamily::Mercury,
                &fixture.join("procpar"),
                &root,
                &root.join("global"),
                BTreeMap::new(),
                [],
            )
            .unwrap_or_else(|error| panic!("{name}: {error:#}"));
            let expected = Program::open_for(&fixture, ConsoleFamily::Mercury).unwrap();
            assert_eq!(
                program.acodes.len(),
                expected.acodes.len(),
                "{name}: FID count"
            );
            assert_eq!(program.rtpars, expected.rtpars, "{name}: RTparams");
            assert_eq!(program.tables, expected.tables, "{name}: phase tables");
            for (element, (native, original)) in
                program.acodes.iter().zip(&expected.acodes).enumerate()
            {
                if let Some(offset) = native.iter().zip(original).position(|(a, b)| a != b) {
                    let start = offset.saturating_sub(8) & !1;
                    let end = (offset + 9).min(native.len()).min(original.len());
                    panic!(
                        "{name} FID {}: A-code byte {offset}, native {:02x?}, original {:02x?}",
                        element + 1,
                        &native[start..end],
                        &original[start..end]
                    );
                }
                assert_eq!(native.len(), original.len(), "{name}: A-code length");
            }
            let (_destination, dataset) = acquire_reference(program, expected, abort);
            let dataset = dataset.unwrap();
            assert_eq!(dataset.header.trace_count(), if abort { 1 } else { 3 });
            assert_eq!(dataset.trace(0).unwrap().points[0].re, 42.0);
            if !abort {
                let spectrum = crate::two_d::transform(
                    &dataset,
                    &dataset.params,
                    &crate::two_d::Options::default(),
                )
                .unwrap();
                assert!(spectrum.f1.count >= 3);
            }
        }
    }

    fn acquire_reference(
        program: Program,
        expected: Program,
        abort: bool,
    ) -> (tempfile::TempDir, Option<Dataset>) {
        let cancel = Arc::new(AtomicBool::new(false));
        let in_console = cancel.clone();
        let broker = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = broker.local_addr().unwrap();
        let simulator = thread::spawn(move || {
            let (mut control, mut status) = Ports::new().accept(&broker, 1);
            assert_eq!(text(&fixed::<512>(&mut control)), "15\n");
            let mut heartbeat = [0; 512];
            heartbeat[..4].copy_from_slice(&3_i32.to_be_bytes());
            heartbeat[78..80].copy_from_slice(&ACQ_IDLE.to_be_bytes());
            status.write_all(&heartbeat).unwrap();
            let (_unused, mut uplink) = Ports::new().accept(&broker, 2);
            let (mut downlink, mut replies) = Ports::new().accept(&broker, 3);
            assert_eq!(
                text(&fixed::<200>(&mut downlink)),
                "startExp none none 0 1 0"
            );
            reply(&mut replies, "OK");
            let command = fixed::<200>(&mut downlink);
            let fields: Vec<_> = text(&command).split_whitespace().collect();
            let label = fields[2].strip_suffix("rtv").unwrap();
            let variables = expected.rtpars;
            assert_eq!(
                text(&command),
                format!("downLoad Dynamic {label}rtv {} 1 0", variables.len())
            );
            reply(&mut replies, "OK 64");
            let mut received = vec![0; variables.len()];
            downlink.read_exact(&mut received).unwrap();
            assert_eq!(received, variables);
            let tables = expected.tables;
            let max_table = tables.iter().map(Vec::len).max().unwrap();
            assert_eq!(
                text(&fixed::<200>(&mut downlink)),
                format!("downLoad Tables {label} {max_table} {} 0", tables.len())
            );
            reply(&mut replies, "OK 64");
            for table in tables {
                assert_eq!(
                    fixed::<4>(&mut downlink),
                    (table.len() as u32).to_be_bytes()
                );
                let mut received = vec![0; table.len()];
                downlink.read_exact(&mut received).unwrap();
                assert_eq!(received, table);
            }
            reply(&mut replies, "OK");

            if let Some(waveform) = expected.waveform {
                assert_eq!(
                    text(&fixed::<200>(&mut downlink)),
                    format!("downLoad Dynamic {label}wf {} 1 0", waveform.len())
                );
                reply(&mut replies, "OK 64");
                let mut received = vec![0; waveform.len()];
                downlink.read_exact(&mut received).unwrap();
                assert_eq!(received, waveform);
            }
            let length = expected.buffer_size;
            let count = expected.acodes.len();
            assert_eq!(
                text(&fixed::<200>(&mut downlink)),
                format!("downLoad Fixed {label} {length} {} 0", count + 1)
            );
            reply(&mut replies, "OK 64");
            assert_eq!(
                text(&fixed::<512>(&mut control)),
                format!("3\nPARSE_ACODE {label}, {count}, 2, 0;")
            );
            let mut acode = vec![0; length];
            for original in expected.acodes {
                downlink.read_exact(&mut acode).unwrap();
                assert_eq!(
                    acode
                        .iter()
                        .zip(&original)
                        .position(|(actual, expected)| actual != expected),
                    None,
                    "Downloaded A-code differs from the original"
                );
                assert!(acode[original.len()..].iter().all(|&byte| byte == 0));
            }
            downlink.read_exact(&mut acode).unwrap();
            assert_eq!(
                &acode[..8],
                &[ACODE_STATUS.to_be_bytes(), DOWNLOAD_COMPLETE.to_be_bytes()].concat()
            );
            heartbeat[4..8].copy_from_slice(&4_i32.to_be_bytes());
            heartbeat[8..12].copy_from_slice(&1_i32.to_be_bytes());
            heartbeat[78..80].copy_from_slice(&20_i16.to_be_bytes());
            status.write_all(&heartbeat[..19]).unwrap();
            status.write_all(&heartbeat[19..]).unwrap();
            // Command and FID channels are independent. Keep this test of
            // unsolicited telemetry ordered before the one-FID test may end.
            thread::sleep(Duration::from_millis(50));
            let samples = expected.layout.samples();
            let bytes = samples * 4;
            let mut data = vec![0; bytes as usize];
            if expected.console == ConsoleFamily::Mercury {
                data[4..8].copy_from_slice(&(-70_000_i32).to_be_bytes());
            }
            let to_send = if abort { usize::from(count > 1) } else { count };
            if expected.console == ConsoleFamily::Mercury && !abort {
                send_end_status(
                    &mut uplink,
                    [1, 0, 8, 8, samples, bytes, 0, 0, 0, 14, 103, 0],
                );
            }
            for index in 0..to_send as u32 {
                uplink.write_all(b"UPLINK").unwrap();
                for value in [index + 1, 0, 8, 8, samples, bytes, 0, 0, 0, 11, 0, 0] {
                    uplink.write_all(&value.to_be_bytes()).unwrap();
                }
                data[..4].copy_from_slice(&(42 + index).to_be_bytes());
                uplink.write_all(&data).unwrap();
            }
            if abort {
                in_console.store(true, Ordering::Release);
                assert_eq!(text(&fixed::<512>(&mut control)), "4\n");
                if expected.console == ConsoleFamily::Mercury {
                    send_end_status(
                        &mut uplink,
                        [1, 0, 8, 8, samples, bytes, 0, 0, 0, 14, 103, 0],
                    );
                }
                send_end_status(&mut uplink, [0, 0, 0, 0, 0, 0, 0, 0, 0, 16, 16, 0]);
                send_alert(&mut status, 16, 16);
                send_alert(&mut status, 90, 0);
            }
            assert_eq!(control.read(&mut [0]).unwrap(), 0);
        });
        let destination = tempfile::tempdir().unwrap();
        let received_status = std::sync::Mutex::new(false);
        let reported_warning = std::sync::Mutex::new(false);
        let outcome = program
            .run(
                address,
                destination.path(),
                &cancel,
                &|line| {
                    if line.ends_with("warning 103") {
                        *reported_warning.lock().unwrap() = true;
                    }
                },
                &|snapshot| {
                    assert_eq!(snapshot.fid, 1);
                    assert_eq!(snapshot.transients, 4);
                    *received_status.lock().unwrap() = true;
                },
            )
            .unwrap();
        simulator.join().unwrap();
        assert!(*received_status.lock().unwrap());
        assert_eq!(
            *reported_warning.lock().unwrap(),
            program.console == ConsoleFamily::Mercury
        );
        assert!(!outcome.failed);
        assert!(
            outcome
                .message
                .contains(if abort { "confirmed abort" } else { "complete" })
        );
        let dataset = outcome.archive.map(|path| Dataset::open(&path).unwrap());
        (destination, dataset)
    }

    #[test]
    fn refuses_invalid_psg_payloads_before_connecting() {
        assert!(decode_acodes(&[0; 8], 1, Endian::Little).is_err());
        let mut blocks = Vec::new();
        encode_record(&mut blocks, &[0, 99], 128, FIRST_CODE.len());
        assert!(decode_acodes(&blocks, 1, Endian::Little).is_err());
        assert!(decompress(&[0, 99], &FIRST_CODE, FIRST_CODE.len()).is_err());
        assert!(decode_tables(&[0; 4], Endian::Little).is_err());
    }
}
