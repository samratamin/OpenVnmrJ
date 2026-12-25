mod archive;
mod console;
mod contour;
mod ddr;
mod fid;
mod hardware_task;
mod inova;
mod instrument;
mod macro_task;
mod magic;
mod mas;
mod native;
mod prediction;
mod psg;
mod signal;
mod time_domain;
mod two_d;
mod workspace;

use eframe::egui::{self, Color32, Frame, RichText};
use fid::{Dataset, Trace};
use inova::acquisition::{self as native_acquisition, Event as NativeAcquisitionEvent};
use instrument::{Acquisition, ConsoleFamily, Profile, Report};
use magic::Value;
use rustfft::num_complex::Complex32;
use signal::{Axis, Curve};
use std::{
    collections::BTreeMap,
    io::Read,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::{Duration, Instant},
};
use workspace::WorkspaceUi;

const SURFACE: Color32 = Color32::from_rgb(241, 244, 247);
const BORDER: Color32 = Color32::from_rgb(200, 209, 220);
const INK: Color32 = Color32::from_rgb(31, 43, 57);
const MUTED: Color32 = Color32::from_rgb(77, 92, 108);
const ACCENT: Color32 = Color32::from_rgb(27, 91, 145);
const AMBER: Color32 = Color32::from_rgb(135, 77, 17);

fn main() -> eframe::Result {
    let mut args = std::env::args_os().skip(1);
    let first = args.next();
    if !cfg!(feature = "reference-runtime")
        && first.as_deref().is_some_and(|arg| {
            ["--provision", "--check-engine", "--check-console"]
                .iter()
                .any(|option| arg == std::ffi::OsStr::new(option))
        })
    {
        eprintln!("This command is available only with --features reference-runtime.");
        std::process::exit(2);
    }
    if first.as_deref() == Some(std::ffi::OsStr::new("--provision")) {
        if let Err(error) = Profile::load().and_then(|profile| instrument::provision(&profile)) {
            eprintln!("{error:#}");
            std::process::exit(1);
        }
        return Ok(());
    }
    if first.as_deref() == Some(std::ffi::OsStr::new("--inspect")) {
        let result = args
            .next()
            .map(PathBuf::from)
            .ok_or_else(|| anyhow::anyhow!("Usage: rustnmrj --inspect PATH"))
            .and_then(|path| {
                let dataset = Dataset::open(&path)?;
                let trace = dataset.trace(0)?;
                println!(
                    "{} traces, {} samples in trace 1",
                    dataset.header.trace_count(),
                    trace.points.len()
                );
                if let Some(sequence) = dataset.params.text("seqfil") {
                    println!("Sequence: {sequence}");
                }
                if let Some(width) = dataset.params.number("sw") {
                    println!("Sweep width: {width} Hz");
                }
                Ok(())
            });
        if let Err(error) = result {
            eprintln!("{error:#}");
            std::process::exit(1);
        }
        return Ok(());
    }
    if first.as_deref() == Some(std::ffi::OsStr::new("--check-engine")) {
        let result = args
            .next()
            .map(PathBuf::from)
            .ok_or_else(|| anyhow::anyhow!("Usage: rustnmrj --check-engine /vnmr"))
            .and_then(|path| instrument::check_processing_engine(&path));
        match result {
            Ok(report) => println!("{report}"),
            Err(error) => {
                eprintln!("{error:#}");
                std::process::exit(1);
            }
        }
        return Ok(());
    }
    if first.as_deref() == Some(std::ffi::OsStr::new("--check-console")) {
        let result = args
            .next()
            .map(PathBuf::from)
            .ok_or_else(|| {
                anyhow::anyhow!("Usage: rustnmrj --check-console VNMR_INSTALLATION [ARCHIVE]")
            })
            .and_then(|runtime| {
                let archive = args
                    .next()
                    .map(PathBuf::from)
                    .map(|path| Dataset::open(&path))
                    .transpose()?;
                let profile = Profile {
                    runtime,
                    ..Profile::default()
                };
                check_console(&profile, archive.as_ref())
            });
        if let Err(error) = result {
            eprintln!("{error:#}");
            std::process::exit(1);
        }
        return Ok(());
    }
    if first.as_deref() == Some(std::ffi::OsStr::new("--replay-inova-fid")) {
        let paths: Vec<_> = args.map(PathBuf::from).collect();
        let result = match paths.as_slice() {
            [input, procpar, output] => inova::replay(input, procpar, output),
            _ => Err(anyhow::anyhow!(
                "Usage: rustnmrj --replay-inova-fid UPLOAD PROCPAR OUTPUT.fid"
            )),
        };
        match result {
            Ok(report) => println!("{report}"),
            Err(error) => {
                eprintln!("{error:#}");
                std::process::exit(1);
            }
        }
        return Ok(());
    }
    if let Some(command @ ("--inspect-inova-experiment" | "--inspect-mercury-experiment")) =
        first.as_deref().and_then(std::ffi::OsStr::to_str)
    {
        let console = if command == "--inspect-inova-experiment" {
            ConsoleFamily::Inova
        } else {
            ConsoleFamily::Mercury
        };
        let paths: Vec<_> = args.map(PathBuf::from).collect();
        let result = match paths.as_slice() {
            [experiment, runtime, globals] => {
                native_acquisition::inspect_experiment(experiment, runtime, globals, console)
            }
            _ => Err(anyhow::anyhow!(
                "Usage: rustnmrj {command} EXPERIMENT VNMR_SYSTEM GLOBALS"
            )),
        };
        match result {
            Ok(report) => println!("{report}"),
            Err(error) => {
                eprintln!("{error:#}");
                std::process::exit(1);
            }
        }
        return Ok(());
    }
    if let Some(
        command @ ("--inspect-inova-bundle" | "--inspect-mercury-bundle" | "--inspect-ddr-bundle"),
    ) = first.as_deref().and_then(std::ffi::OsStr::to_str)
    {
        let result = args
            .next()
            .map(PathBuf::from)
            .ok_or_else(|| anyhow::anyhow!("Usage: rustnmrj {command} DIRECTORY"))
            .and_then(|path| match command {
                "--inspect-mercury-bundle" => {
                    native_acquisition::inspect_bundle(&path, ConsoleFamily::Mercury)
                }
                "--inspect-ddr-bundle" => ddr::inspect_bundle(&path),
                _ => native_acquisition::inspect_bundle(&path, ConsoleFamily::Inova),
            });
        match result {
            Ok(report) => println!("{report}"),
            Err(error) => {
                eprintln!("{error:#}");
                std::process::exit(1);
            }
        }
        return Ok(());
    }
    if let Some(
        command @ ("--inspect-mr-experiment" | "--inspect-mr-site" | "--inspect-ddr-site"),
    ) = first.as_deref().and_then(std::ffi::OsStr::to_str)
    {
        let result = (|| {
            let (Some(experiment), Some(second)) = (args.next(), args.next()) else {
                anyhow::bail!(
                    "Usage: rustnmrj {command} EXPERIMENT VNMR_DIRECTORY VNMR_GLOBALS [CONSOLE_ID]"
                );
            };
            let mut procpar = PathBuf::from(experiment);
            if procpar.is_dir() {
                procpar.push("procpar");
            }
            if command != "--inspect-mr-experiment" {
                let globals = args
                    .next()
                    .map(PathBuf::from)
                    .ok_or_else(|| anyhow::anyhow!("Specify the VNMR global parameter file"))?;
                let default = if command == "--inspect-mr-site" { 1 } else { 0 };
                let console_id = args
                    .next()
                    .map(|value| value.to_string_lossy().parse::<i16>())
                    .transpose()?
                    .unwrap_or(default);
                return ddr::inspect_dds_site(
                    &procpar,
                    &PathBuf::from(second),
                    &globals,
                    console_id,
                );
            }
            let runtime = args
                .next()
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/vnmr"));
            ddr::inspect_mr_experiment(&procpar, &PathBuf::from(second), &runtime)
        })();
        match result {
            Ok(report) => println!("{report}"),
            Err(error) => {
                eprintln!("{error:#}");
                std::process::exit(1);
            }
        }
        return Ok(());
    }
    if first.as_deref() == Some(std::ffi::OsStr::new("--probe-dds")) {
        let result = args
            .next()
            .and_then(|value| value.into_string().ok())
            .ok_or_else(|| anyhow::anyhow!("Usage: rustnmrj --probe-dds HOST_INTERFACE_IPV4"))
            .and_then(|value| Ok(value.parse()?))
            .and_then(|interface| ddr::diagnose(interface, None));
        match result {
            Ok(report) => println!("{report}"),
            Err(error) => {
                eprintln!("{error:#}");
                std::process::exit(1);
            }
        }
        return Ok(());
    }
    if first.as_deref() == Some(std::ffi::OsStr::new("--probe-inova")) {
        let result = args
            .next()
            .and_then(|address| address.into_string().ok())
            .ok_or_else(|| anyhow::anyhow!("Usage: rustnmrj --probe-inova CONSOLE_IPV4"))
            .and_then(|address| Ok(address.parse()?))
            .and_then(|address| inova::diagnose(address, ConsoleFamily::Inova));
        match result {
            Ok(report) => println!("{report}"),
            Err(error) => {
                eprintln!("{error:#}");
                std::process::exit(1);
            }
        }
        return Ok(());
    }
    let launch_path = first.map(PathBuf::from);
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1180.0, 740.0])
            .with_min_inner_size([810.0, 570.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };
    eframe::run_native(
        "RustNMRJ",
        options,
        Box::new(move |creation| Ok(Box::new(App::new(creation, launch_path)))),
    )
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Domain {
    #[default]
    Spectrum,
    Fid,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Component {
    #[default]
    Real,
    Magnitude,
    Imaginary,
}

struct LoadedTrace {
    dataset: Dataset,
    index: u64,
    fid: Trace,
    spectrum: Option<Vec<Complex32>>,
    new_archive: bool,
    notes: String,
}

struct Processed2d {
    spectrum: two_d::Spectrum,
    contours: contour::Contours,
}

struct App {
    workspace: WorkspaceUi,
    profile: Profile,
    draft: Profile,
    report: Report,
    last_error: Option<String>,
    notice: Option<String>,
    loaded: Option<LoadedTrace>,
    data_task: Option<Receiver<Result<LoadedTrace, String>>>,
    save_task: Option<Receiver<Result<PathBuf, String>>>,
    two_d_task: Option<Receiver<Result<Processed2d, String>>>,
    two_d_spectrum: Option<two_d::Spectrum>,
    contours: Option<contour::Contours>,
    contour_visible: bool,
    contour_id: usize,
    contour_level: usize,
    contour_negative: bool,
    macro_task: Option<macro_task::ScriptTask>,
    ui_context: egui::Context,
    recipe_active: BTreeMap<String, bool>,
    recipe: BTreeMap<String, Value>,
    acquisition_task: Option<Receiver<Result<String, String>>>,
    hardware_task: Option<hardware_task::Task>,
    hardware_snapshot: Option<(inova::control::Snapshot, Instant)>,
    hardware_diagnostics: String,
    hardware_lock_calibration: BTreeMap<String, f64>,
    report_task: Option<Receiver<Report>>,
    domain: Domain,
    component: Component,
    phase: f32,
    first_order_phase: f32,
    line_broadening: Option<f64>,
    fourier_points: Option<usize>,
    curve: Curve,
    other_domain_range: Option<[f64; 2]>,
    template: Option<PathBuf>,
    compiled_program: Option<PathBuf>,
    inova_template: Option<(PathBuf, fid::Parameters)>,
    inova_job: Option<native_acquisition::Job>,
    latest_native_fid: Option<PathBuf>,
    close_after_abort: bool,
    acquisition_output: String,
    transcript: String,
    command_input: String,
    command_history: Vec<String>,
    history_position: usize,
}

impl App {
    fn new(creation: &eframe::CreationContext<'_>, path: Option<PathBuf>) -> Self {
        workspace::apply_style(&creation.egui_ctx);
        let (profile, last_error) = match Profile::load() {
            Ok(profile) => (profile, None),
            Err(error) => (Profile::default(), Some(format!("{error:#}"))),
        };
        let mut app = Self {
            workspace: WorkspaceUi::default(),
            report: Report {
                summary: "Checking host".into(),
                details: String::new(),
                ready: false,
            },
            draft: profile.clone(),
            profile,
            last_error,
            notice: None,
            loaded: None,
            data_task: None,
            save_task: None,
            two_d_task: None,
            two_d_spectrum: None,
            contours: None,
            contour_visible: false,
            contour_id: 0,
            contour_level: 0,
            contour_negative: true,
            macro_task: None,
            ui_context: creation.egui_ctx.clone(),
            recipe_active: BTreeMap::new(),
            recipe: BTreeMap::new(),
            acquisition_task: None,
            hardware_task: None,
            hardware_snapshot: None,
            hardware_diagnostics: String::new(),
            hardware_lock_calibration: BTreeMap::new(),
            report_task: None,
            domain: Domain::Spectrum,
            component: Component::Real,
            phase: 0.0,
            first_order_phase: 0.0,
            line_broadening: None,
            fourier_points: None,
            curve: Curve::default(),
            other_domain_range: None,
            template: None,
            compiled_program: None,
            inova_template: None,
            inova_job: None,
            latest_native_fid: None,
            close_after_abort: false,
            acquisition_output: String::new(),
            transcript: String::new(),
            command_input: String::new(),
            command_history: Vec::new(),
            history_position: 0,
        };
        app.refresh_report();
        if let Some(path) = path.or_else(example_path) {
            app.open_dataset(path, 0);
        }
        app
    }

    fn open_dataset(&mut self, path: PathBuf, index: u64) {
        if self.processing() {
            return;
        }
        if path.extension().is_some_and(|extension| extension == "par") && path.is_dir() {
            let procpar = path.join("procpar");
            match fid::Parameters::open(&procpar) {
                Ok(parameters) => {
                    self.inova_template = Some((procpar, parameters));
                    self.compiled_program = None;
                    self.recipe.clear();
                    self.recipe_active.clear();
                    self.loaded = None;
                    self.two_d_spectrum = None;
                    self.contours = None;
                    self.contour_visible = false;
                    self.curve = Curve::default();
                    self.workspace.follow_archive(&path);
                    self.workspace.show_acquisition_parameters();
                    self.notice = Some(format!(
                        "Opened {}",
                        path.file_name().unwrap_or_default().to_string_lossy()
                    ));
                    self.last_error = None;
                }
                Err(error) => self.data_error(format!("{error:#}")),
            }
            return;
        }
        self.load_view(path, index, None, None, true);
    }

    fn current_parameters(&self) -> Option<&fid::Parameters> {
        self.inova_template
            .as_ref()
            .map(|(_, parameters)| parameters)
            .or_else(|| self.loaded.as_ref().map(|view| &view.dataset.params))
    }

    fn current_procpar(&self) -> Option<PathBuf> {
        self.inova_template
            .as_ref()
            .map(|(procpar, _)| procpar.clone())
            .or_else(|| {
                self.loaded.as_ref().map(|view| {
                    let directory = &view.dataset.directory;
                    let root = if directory.ends_with("datdir") {
                        directory.parent().unwrap_or(directory)
                    } else {
                        directory
                    };
                    root.join("procpar")
                })
            })
    }

    fn load_view(
        &mut self,
        path: PathBuf,
        index: u64,
        points: Option<usize>,
        recipe: Option<fid::Processing>,
        new_archive: bool,
    ) {
        let (sender, receiver) = mpsc::channel();
        self.data_task = Some(receiver);
        self.last_error = None;
        thread::spawn(move || {
            let result = (|| -> anyhow::Result<LoadedTrace> {
                let path = path.canonicalize().unwrap_or(path);
                let dataset = Dataset::open(&path)?;
                let fid = dataset.trace(index)?;
                let points = if new_archive {
                    fourier_size(&dataset)
                } else {
                    points
                };
                let spectrum = if dataset.header.is_spectrum() {
                    Some(fid.points.clone())
                } else if fid.complex && fid.points.len() > 1 {
                    Some(if let Some(recipe) = recipe {
                        recipe.transform(&fid, points, dataset.header.status & 0x80 != 0)?
                    } else {
                        let points =
                            points.filter(|size| !new_archive || *size >= fid.points.len());
                        if points.is_none() {
                            fid::transform(&fid)?
                        } else {
                            fid::transform_with(&fid, points, None)?
                        }
                    })
                } else {
                    None
                };
                let notes_directory = if dataset.directory.ends_with("datdir") {
                    dataset.directory.parent().unwrap_or(&dataset.directory)
                } else {
                    &dataset.directory
                };
                let mut notes = Vec::new();
                if let Ok(file) = std::fs::File::open(notes_directory.join("text")) {
                    let _ = file.take(64 * 1024).read_to_end(&mut notes);
                }
                Ok(LoadedTrace {
                    dataset,
                    notes: String::from_utf8_lossy(&notes).trim().to_owned(),
                    index,
                    fid,
                    spectrum,
                    new_archive,
                })
            })();
            let _ = sender.send(result.map_err(|error| format!("{error:#}")));
        });
    }

    fn choose_dataset(&mut self, folder: bool) {
        let mut dialog = rfd::FileDialog::new().set_title("Open VNMR data");
        if let Some(directory) = self.workspace.directory() {
            dialog = dialog.set_directory(directory);
        }
        if let Some(path) = if folder {
            dialog.pick_folder()
        } else {
            dialog.pick_file()
        } {
            self.open_dataset(path, 0);
        }
    }

    fn refresh_report(&mut self) {
        let profile = self.profile.clone();
        let (sender, receiver) = mpsc::channel();
        self.report_task = Some(receiver);
        thread::spawn(move || {
            let _ = sender.send(instrument::report(&profile));
        });
    }

    fn run_background(
        &mut self,
        action: impl FnOnce(Profile) -> anyhow::Result<String> + Send + 'static,
    ) {
        let profile = self.profile.clone();
        let (sender, receiver) = mpsc::channel();
        self.acquisition_task = Some(receiver);
        self.last_error = None;
        self.acquisition_output.clear();
        thread::spawn(move || {
            let _ = sender.send(action(profile).map_err(|error| format!("{error:#}")));
        });
    }

    fn start_acquisition(&mut self, program: Option<PathBuf>) -> anyhow::Result<String> {
        use anyhow::{Context, ensure};
        ensure!(
            self.inova_job.is_none()
                && self.acquisition_task.is_none()
                && self.hardware_task.is_none(),
            "An acquisition operation is already in progress"
        );
        if self.profile.console.uses_tcp_broker() || self.profile.console.is_dds() {
            let console = self.profile.console;
            let editable = |name| {
                if console.is_dds() {
                    ddr::editable_parameter(name)
                } else if console == ConsoleFamily::Mercury {
                    psg::mercury_editable_parameter(name)
                } else {
                    psg::editable_parameter(name)
                }
            };
            let address = if console.is_dds() {
                self.profile.dds_interface()?
            } else {
                self.profile.tcp_console_target()?
            };
            let folder = instrument::native_acquisition_directory()?;
            let source = if let Some(bundle) = program.or_else(|| self.compiled_program.clone()) {
                let changed = self.recipe.keys().find(|name| {
                    editable(name.as_str())
                        || if console.is_dds() {
                            name.as_str() == "Hseq"
                        } else {
                            console == ConsoleFamily::Inova && psg::editable_flag(name.as_str())
                        }
                });
                ensure!(
                    changed.is_none(),
                    "The compiled bundle predates the current {} assignment. Load a bundle compiled with the intended settings.",
                    changed.map_or("acquisition", String::as_str)
                );
                self.compiled_program = Some(bundle.clone());
                native_acquisition::Source::Bundle(bundle)
            } else {
                let procpar = self
                    .current_procpar()
                    .context("Open a VNMR experiment or parameter set before go")?;
                let mut edits: BTreeMap<_, _> = self
                    .recipe
                    .iter()
                    .filter_map(|(key, value)| match value {
                        Value::Real(number) if editable(key.as_str()) => {
                            Some((key.clone(), *number))
                        }
                        _ => None,
                    })
                    .collect();
                if console.is_dds() {
                    native_acquisition::Source::DdsExperiment(ddr::DdsExperiment {
                        procpar,
                        runtime: self.profile.runtime.clone(),
                        globals: self.profile.vnmr_globals_file()?,
                        edits,
                        lock_calibration: self.hardware_lock_calibration.clone(),
                        decoupling: self
                            .recipe
                            .get("Hseq")
                            .map(|value| value.text().map(str::to_owned))
                            .transpose()?,
                    })
                } else {
                    edits.extend(
                        self.hardware_lock_calibration
                            .iter()
                            .map(|(name, value)| (name.clone(), *value)),
                    );
                    native_acquisition::Source::Experiment {
                        procpar,
                        runtime: self.profile.runtime.clone(),
                        globals: self.profile.vnmr_globals_file()?,
                        edits,
                        flags: self
                            .recipe
                            .iter()
                            .filter_map(|(key, value)| match value {
                                Value::Text(text) if psg::editable_flag(key) => {
                                    Some((key.clone(), text.clone()))
                                }
                                _ => None,
                            })
                            .collect(),
                    }
                }
            };
            self.acquisition_output.clear();
            self.last_error = None;
            self.hardware_snapshot = None;
            self.inova_job = Some(native_acquisition::Job::start(
                address, console, source, folder,
            ));
            Ok(format!(
                "Preparing the native {} acquisition at {address}",
                console.label()
            ))
        } else {
            ensure!(
                program.is_none(),
                "Choose an INOVA, Mercury-VX, or Mercuryplus profile to open this compiled bundle"
            );
            ensure!(
                cfg!(feature = "reference-runtime") && self.report.ready,
                "Configure the console before acquiring data"
            );
            let template = self
                .template
                .clone()
                .context("Select a calibrated procpar in Acquire")?;
            self.run_background(move |profile| {
                let result = instrument::acquire(&profile, Acquisition::Go, Some(&template))?;
                Ok(format!("VNMR submission command returned. Check acquisition status at the console.\nExperiment {}\nLog {}\n{}",
                           result.experiment.display(), result.log.display(), result.output))
            });
            Ok("Submitting through the reference runtime".into())
        }
    }

    fn abort_acquisition(&mut self) -> anyhow::Result<String> {
        use anyhow::ensure;
        if let Some(job) = &self.inova_job {
            let sent = job.abort();
            return Ok(if sent {
                "Abort requested"
            } else {
                "Abort is already pending"
            }
            .into());
        }
        ensure!(
            !self.profile.console.uses_tcp_broker() && !self.profile.console.is_dds(),
            "No native acquisition is active"
        );
        ensure!(
            cfg!(feature = "reference-runtime")
                && self.report.ready
                && self.acquisition_task.is_none(),
            "No reference acquisition session is available"
        );
        self.run_background(|profile| {
            let result = instrument::acquire(&profile, Acquisition::Abort, None)?;
            Ok(format!(
                "VNMR abort command returned. Check the instrument state.\nLog {}\n{}",
                result.log.display(),
                result.output
            ))
        });
        Ok("Abort requested through the reference runtime".into())
    }

    fn poll_inova(&mut self, ctx: &egui::Context) {
        for _ in 0..32 {
            let Some(job) = &self.inova_job else { break };
            match job.progress.try_recv() {
                Ok(NativeAcquisitionEvent::Status(snapshot)) => {
                    self.hardware_snapshot = Some((snapshot, Instant::now()));
                }
                Ok(NativeAcquisitionEvent::Progress(message)) => {
                    self.append_inova_output(&message);
                }
                Ok(NativeAcquisitionEvent::Complete(result)) => {
                    self.inova_job = None;
                    match result {
                        Ok(result) => {
                            if let Some(archive) = result.archive {
                                self.append_inova_output(&format!(
                                    "Acquired archive {}",
                                    archive.display()
                                ));
                                self.latest_native_fid = Some(archive);
                            }
                            self.append_inova_output(&result.message);
                            if result.failed {
                                self.last_error = Some(result.message);
                            } else {
                                self.notice = Some(result.message);
                            }
                        }
                        Err(error) => {
                            let error = format!("{error:#}");
                            self.append_inova_output(&error);
                            self.last_error = Some(error);
                        }
                    }
                    if self.close_after_abort && self.last_error.is_none() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    self.close_after_abort = false;
                    break;
                }
                Err(TryRecvError::Disconnected) => {
                    self.close_after_abort = false;
                    self.inova_job = None;
                    self.data_error(
                        "The INOVA worker stopped before confirming the console state".into(),
                    );
                    break;
                }
                Err(TryRecvError::Empty) => break,
            }
        }
    }

    fn request_close(&mut self, ctx: &egui::Context) {
        if let Some(job) = &self.inova_job {
            self.close_after_abort = true;
            if job.abort() {
                self.notice = Some("Waiting for the INOVA abort acknowledgement".into());
            }
        } else {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }

    fn append_inova_output(&mut self, message: &str) {
        self.acquisition_output.push_str(message);
        self.acquisition_output.push('\n');
        self.append_transcript(message);
    }

    fn poll(&mut self, ctx: &egui::Context) {
        if let Some(task) = &self.save_task {
            match task.try_recv() {
                Ok(Ok(path)) => {
                    self.save_task = None;
                    let message = format!("Saved VNMR archive to {}", path.display());
                    self.append_transcript(&message);
                    self.notice = Some(message);
                }
                Ok(Err(error)) => {
                    self.save_task = None;
                    self.data_error(error);
                }
                Err(TryRecvError::Disconnected) => {
                    self.save_task = None;
                    self.data_error(
                        "The VNMR archive writer stopped before publishing the archive".into(),
                    );
                }
                Err(TryRecvError::Empty) => {}
            }
        }

        if let Some(task) = &self.data_task {
            match task.try_recv() {
                Ok(result) => {
                    self.data_task = None;
                    self.notice = None;
                    match result {
                        Ok(loaded) => {
                            if loaded.new_archive {
                                self.inova_template = None;
                                self.compiled_program = None;
                                let params = &loaded.dataset.params;
                                self.phase = params.number("rp").unwrap_or_default() as f32;
                                self.first_order_phase =
                                    params.number("lp").unwrap_or_default() as f32;
                                self.recipe.clear();
                                self.recipe_active.clear();
                                self.two_d_spectrum = None;
                                self.contours = None;
                                self.contour_visible = false;
                                self.line_broadening = None;
                                self.fourier_points = None;
                                self.component = Component::Real;
                                self.workspace.follow_archive(&loaded.dataset.directory);
                                self.other_domain_range = None;
                                self.curve.reset();
                            }
                            let domain = if loaded.spectrum.is_some() {
                                Domain::Spectrum
                            } else {
                                Domain::Fid
                            };
                            let initial_range = loaded
                                .new_archive
                                .then(|| Axis::for_trace(&loaded, domain).saved_range(&loaded))
                                .flatten();
                            let new_archive = loaded.new_archive;
                            self.loaded = Some(loaded);
                            if new_archive {
                                self.domain = domain;
                                self.curve.x_range = initial_range;
                            } else {
                                self.switch_display(domain);
                                self.contour_visible = false;
                            }
                            self.build_plot();
                        }
                        Err(error) => self.data_error(error),
                    }
                }
                Err(TryRecvError::Disconnected) => {
                    self.data_task = None;
                    self.notice = None;
                    self.data_error("The data reader stopped unexpectedly.".into());
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        if let Some(task) = &self.two_d_task {
            match task.try_recv() {
                Ok(Ok(processed)) => {
                    self.two_d_task = None;
                    self.two_d_spectrum = Some(processed.spectrum);
                    self.contours = Some(processed.contours);
                    self.contour_visible = true;
                    self.contour_id = self.contour_id.wrapping_add(1);
                    self.notice = Some("2D transform complete".into());
                }
                Ok(Err(error)) => {
                    self.two_d_task = None;
                    self.data_error(error);
                }
                Err(TryRecvError::Disconnected) => {
                    self.two_d_task = None;
                    self.data_error("The 2D worker stopped unexpectedly.".into());
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        self.poll_inova(ctx);
        self.poll_hardware();
        self.poll_macro();
        if let Some(task) = &self.report_task {
            match task.try_recv() {
                Ok(report) => {
                    self.report = report;
                    self.report_task = None;
                }
                Err(TryRecvError::Disconnected) => self.report_task = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        if let Some(task) = &self.acquisition_task {
            match task.try_recv() {
                Ok(result) => {
                    self.acquisition_output = match result {
                        Ok(log) => log,
                        Err(error) => format!("Command failed\n{error}"),
                    };
                    self.acquisition_task = None;
                    self.refresh_report();
                }
                Err(TryRecvError::Disconnected) => {
                    self.acquisition_task = None;
                    self.acquisition_output = "The command worker stopped unexpectedly.".into();
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        if self.processing()
            || self.report_task.is_some()
            || self.acquisition_task.is_some()
            || self.macro_task.is_some()
            || self.inova_job.is_some()
            || self.hardware_task.is_some()
        {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
    }

    fn processing(&self) -> bool {
        self.data_task.is_some() || self.two_d_task.is_some() || self.save_task.is_some()
    }

    fn apply_recipe(&self, params: &mut fid::Parameters) {
        for (name, value) in &self.recipe {
            params.set(name, value.display());
        }
    }

    fn save_archive(
        &mut self,
        kind: archive::Kind,
        options: archive::Save,
    ) -> anyhow::Result<Option<PathBuf>> {
        use anyhow::{Context, ensure};
        ensure!(
            !self.processing(),
            "The current VNMR data operation is still running"
        );
        let source = match kind {
            archive::Kind::Fid => self
                .loaded
                .as_ref()
                .context("Open a VNMR FID before using svf")?
                .dataset
                .fid_archive_source()?,
            archive::Kind::Parameters => archive::Source {
                procpar: self
                    .current_procpar()
                    .context("Open a VNMR experiment before using svp")?,
                fid: None,
            },
        };
        let directory = source
            .procpar
            .parent()
            .context("Missing source experiment directory")?;
        let parent = directory.parent();
        let mut chosen = options.path.clone();
        if chosen.is_none() {
            let mut dialog = rfd::FileDialog::new().set_title(format!("Save {}", kind.label()));
            if let Some(parent) = parent {
                dialog = dialog.set_directory(parent);
            }
            if let Some(filename) = directory.file_stem().and_then(|stem| stem.to_str()) {
                dialog = dialog.set_file_name(format!("{filename}-copy.{}", kind.extension()));
            }
            chosen = dialog.save_file();
        }
        let Some(mut path) = chosen else {
            return Ok(None);
        };
        if path.is_relative()
            && let Some(parent) = parent
        {
            path = parent.join(path);
        }
        let destination = archive::destination(&path, kind)?;
        let mut edits = self.recipe.clone();
        if let Some(loaded) = &self.loaded {
            for (name, value) in [
                (
                    "rp",
                    (loaded.dataset.params.number("rp").unwrap_or_default() as f32 != self.phase)
                        .then_some(f64::from(self.phase)),
                ),
                (
                    "lp",
                    (loaded.dataset.params.number("lp").unwrap_or_default() as f32
                        != self.first_order_phase)
                        .then_some(f64::from(self.first_order_phase)),
                ),
                ("lb", self.line_broadening),
                ("fn", self.fourier_points.map(|size| (size * 2) as f64)),
            ] {
                if let Some(value) = value
                    && loaded.dataset.params.number(name) != Some(value)
                {
                    edits.insert(name.to_owned(), Value::Real(value));
                }
            }
        }
        let active = self.recipe_active.clone();
        let (send, receive) = mpsc::channel();
        self.save_task = Some(receive);
        self.last_error = None;
        let target = destination.clone();
        thread::spawn(move || {
            let result = source
                .save(&target, &options, &edits, &active)
                .map_err(|error| format!("{error:#}"));
            let _ = send.send(result);
        });
        Ok(Some(destination))
    }

    fn process_2d(&mut self, options: two_d::Options) -> anyhow::Result<String> {
        use anyhow::Context;
        let view = self.loaded.as_ref().context("Open a 2D experiment first")?;
        let path = view.dataset.data_path.clone();
        let mut parameters = view.dataset.params.clone();
        self.apply_recipe(&mut parameters);
        if let Some(lb) = self.line_broadening {
            parameters.set("lb", lb.to_string());
        }
        if let Some(fn0) = self.fourier_points {
            parameters.set("fn", (fn0 * 2).to_string());
        }
        parameters.set("rp", self.phase.to_string());
        parameters.set("lp", self.first_order_phase.to_string());
        for (name, enabled) in &self.recipe_active {
            parameters.set_active(name, *enabled);
        }
        let (send, receive) = mpsc::channel();
        self.two_d_task = Some(receive);
        thread::spawn(move || {
            let result = Dataset::open(&path)
                .and_then(|data| two_d::transform(&data, &parameters, &options))
                .map(|spectrum| Processed2d {
                    contours: contour::Contours::from_spectrum(&spectrum),
                    spectrum,
                })
                .map_err(|error| format!("{error:#}"));
            let _ = send.send(result);
        });
        Ok("Processing F2 and F1…".into())
    }

    fn update_2d(
        &mut self,
        apply: impl FnOnce(&mut two_d::Spectrum) + Send + 'static,
    ) -> anyhow::Result<String> {
        use anyhow::Context;
        let mut spectrum = self
            .two_d_spectrum
            .take()
            .context("Run ft2d or wft2d first")?;
        let (send, receive) = mpsc::channel();
        self.two_d_task = Some(receive);
        thread::spawn(move || {
            apply(&mut spectrum);
            let contours = contour::Contours::from_spectrum(&spectrum);
            let _ = send.send(Ok(Processed2d { spectrum, contours }));
        });
        Ok("Updating the 2D spectrum…".into())
    }

    fn data_error(&mut self, error: String) {
        self.append_transcript(&error);
        self.last_error = Some(error);
    }

    fn switch_display(&mut self, domain: Domain) {
        if self.domain == domain {
            return;
        }
        self.domain = domain;
        let outgoing = self.curve.x_range.or(self.curve.drawn_bounds_x);
        let incoming = std::mem::replace(&mut self.other_domain_range, outgoing);
        self.curve.reset();
        self.curve.x_range = incoming;
    }

    fn build_plot(&mut self) {
        let Some(trace) = &self.loaded else { return };
        let baseline_value = |name: &str| match self.recipe.get(name) {
            Some(Value::Real(value)) => *value,
            _ => trace.dataset.params.number(name).unwrap_or_default(),
        };
        self.curve.rebuild(
            trace,
            self.domain,
            self.component,
            self.phase,
            self.first_order_phase,
            signal::Baseline {
                level: baseline_value("lvl"),
                tilt: baseline_value("tlt"),
            },
        );
    }

    fn run_command(&mut self, line: &str, remember: bool) {
        self.append_transcript(&format!("> {line}"));
        self.last_error = None;
        self.notice = None;
        let result = if matches!(line.trim(), "aa" | "aa()") {
            self.abort_acquisition()
        } else if self.macro_task.is_some() {
            Err(anyhow::anyhow!("A VNMR macro is already running"))
        } else if self.processing() {
            Err(anyhow::anyhow!(
                "The current VNMR data operation is still running"
            ))
        } else {
            match native::parse(line) {
                Ok(command) => self.execute_command(command),
                Err(_) => {
                    let mut directories = Vec::new();
                    if let Some(home) = directories::UserDirs::new() {
                        directories.push(home.home_dir().join("vnmrsys/maclib"));
                    }
                    if let Some(data) = &self.loaded
                        && let Some(parent) = data.dataset.directory.parent()
                    {
                        directories.insert(0, parent.join("maclib"));
                    }
                    directories.push(self.profile.runtime.join("maclib"));
                    directories
                        .push(Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/common/maclib"));
                    self.macro_task = Some(macro_task::ScriptTask::start(
                        line,
                        directories,
                        self.ui_context.clone(),
                    ));
                    Ok(String::new())
                }
            }
        };
        match result {
            Ok(output) if !output.is_empty() => {
                self.append_transcript(&output);
                self.notice = Some(output);
            }
            Ok(_) => {}
            Err(error) => {
                self.append_transcript(&format!("{error:#}"));
                self.last_error = Some(format!("{error:#}"));
            }
        }
        if remember {
            self.command_history.push(line.to_owned());
            if self.command_history.len() > 200 {
                self.command_history.remove(0);
            }
            self.history_position = self.command_history.len();
        }
    }

    fn append_transcript(&mut self, message: &str) {
        self.transcript.push_str(message);
        self.transcript.push('\n');
        if self.transcript.len() > 128 * 1024 {
            let mut boundary = self.transcript.len() - 128 * 1024;
            while !self.transcript.is_char_boundary(boundary) {
                boundary += 1;
            }
            self.transcript.drain(..boundary);
        }
    }

    fn execute_command(&mut self, command: native::Command) -> anyhow::Result<String> {
        use anyhow::{Context, ensure};
        use native::Command;
        ensure!(
            !self.processing(),
            "The current VNMR data operation is still running"
        );
        match command {
            Command::Help => Ok(native::HELP.into()),
            Command::Go(program) => self.start_acquisition(program),
            Command::Abort => self.abort_acquisition(),
            Command::Clear => {
                self.transcript.clear();
                Ok(String::new())
            }
            Command::Retrieve(path) => {
                let path = if path.is_relative() && !path.exists() {
                    self.loaded
                        .as_ref()
                        .and_then(|view| view.dataset.directory.parent())
                        .map(|parent| parent.join(&path))
                        .unwrap_or(path)
                } else {
                    path
                };
                self.open_dataset(path, 0);
                Ok("Opening experiment…".into())
            }
            Command::Fid | Command::Spectrum => {
                let loaded = self.loaded.as_ref().context("Open an experiment first")?;
                let spectrum = matches!(command, Command::Spectrum);
                ensure!(
                    spectrum || !loaded.dataset.header.is_spectrum(),
                    "Open the acquired fid file to display time-domain data."
                );
                ensure!(
                    !spectrum || loaded.spectrum.is_some(),
                    "No spectrum is available. Run ft first."
                );
                self.contour_visible = false;
                self.switch_display(if spectrum {
                    Domain::Spectrum
                } else {
                    Domain::Fid
                });
                self.component = Component::Real;
                self.build_plot();
                Ok(String::new())
            }
            Command::SaveArchive(kind) => Ok(self
                .save_archive(kind, archive::Save::default())?
                .map_or_else(String::new, |path| {
                    format!("Saving {} to {}…", kind.label(), path.display())
                })),
            Command::TwoD(options) => self.process_2d(options),
            Command::Rotate(angle) => self.update_2d(move |spectrum| spectrum.rotate(angle)),
            Command::FoldJ => self.update_2d(two_d::Spectrum::fold_j),
            Command::Drift(axis) => {
                ensure!(
                    self.two_d_spectrum
                        .as_ref()
                        .is_some_and(two_d::Spectrum::is_phase_sensitive),
                    "Run ft2d on a phase-sensitive experiment before using dc2d"
                );
                let mut params = self
                    .current_parameters()
                    .context("Open a 2D experiment first")?
                    .clone();
                self.apply_recipe(&mut params);
                params.set("rp", self.phase.to_string());
                params.set("lp", self.first_order_phase.to_string());
                self.update_2d(move |spectrum| spectrum.remove_spectral_drift(axis, &params))
            }

            Command::FitBaseline(edge) => {
                let view = self
                    .loaded
                    .as_ref()
                    .context("Open a spectrum before using dc")?;
                let spectrum = view.spectrum.as_deref().context("Run ft before using dc")?;
                ensure!(!self.contour_visible, "Use dc2d for the contour display");
                let range = Axis::for_trace(view, Domain::Spectrum).spectral_window(
                    spectrum.len(),
                    if self.domain == Domain::Spectrum {
                        self.curve.x_range.or(self.curve.drawn_bounds_x)
                    } else {
                        self.other_domain_range
                    },
                );
                let baseline = signal::Baseline::fit(
                    spectrum,
                    range,
                    edge,
                    self.component,
                    self.phase,
                    self.first_order_phase,
                )?;
                self.recipe
                    .insert("lvl".into(), Value::Real(baseline.level));
                self.recipe.insert("tlt".into(), Value::Real(baseline.tilt));
                self.recipe.insert("dcg".into(), Value::Text(String::new()));
                self.build_plot();
                Ok(String::new())
            }
            Command::CancelBaseline => {
                ensure!(self.loaded.is_some(), "Open an experiment before using cdc");
                self.recipe.insert("lvl".into(), Value::Real(0.0));
                self.recipe.insert("tlt".into(), Value::Real(0.0));
                self.recipe.insert("dcg".into(), Value::Text("cdc".into()));
                self.build_plot();
                Ok(String::new())
            }
            Command::Contour => {
                ensure!(
                    self.contours.is_some(),
                    "Run ft2d or wft2d to calculate a 2D spectrum first"
                );
                self.contour_visible = true;
                Ok(String::new())
            }
            Command::Full => {
                self.curve.reset();
                self.contour_id = self.contour_id.wrapping_add(1);
                Ok(String::new())
            }
            Command::Fourier { weighted, dc } => {
                self.contour_visible = false;
                let loaded = self.loaded.as_ref().context("Open a VNMR FID first")?;
                ensure!(
                    !loaded.dataset.header.is_spectrum(),
                    "The current file already contains processed data"
                );
                let points = self
                    .fourier_points
                    .or_else(|| fourier_size(&loaded.dataset))
                    .filter(|size| *size > 0);
                let mut params = loaded.dataset.params.clone();
                self.apply_recipe(&mut params);
                if let Some(lb) = self.line_broadening {
                    params.set("lb", lb.to_string());
                }
                for (name, enabled) in &self.recipe_active {
                    params.set_active(name, *enabled);
                }
                let path = loaded.dataset.data_path.clone();
                let index = loaded.index;
                self.load_view(
                    path,
                    index,
                    points,
                    Some(fid::Processing {
                        params,
                        weighted,
                        dc,
                    }),
                    false,
                );
                Ok(if weighted {
                    "Processing a 1D trace with native VNMR weighting.".into()
                } else {
                    "Processing a 1D trace with the native FFT.".into()
                })
            }
            Command::Query(name) => {
                let value = self.read_parameter(&name, 1)?;
                Ok(format!("{name} = {}", value.display()))
            }
            Command::MasReference(reference) => {
                let mut params = self
                    .current_parameters()
                    .context("Open an experiment first")?
                    .clone();
                self.apply_recipe(&mut params);
                let changes = reference.parameters(&params)?;
                let message = changes
                    .iter()
                    .find(|(name, _)| *name == "daslp")
                    .map(|(_, value)| format!("daslp = {value:.6}"))
                    .unwrap_or_default();
                self.recipe.extend(
                    changes
                        .into_iter()
                        .map(|(name, value)| (name.to_owned(), magic::Value::Real(value))),
                );
                Ok(message)
            }
            Command::Set { parameter, value } => {
                ensure!(
                    self.current_parameters().is_some(),
                    "Open an experiment first"
                );
                if self.loaded.is_none() {
                    self.recipe.insert(parameter.clone(), Value::Real(value));
                    return Ok(format!("{parameter} = {value}"));
                }
                match parameter.as_str() {
                    "rp" => {
                        self.phase = ((value + 180.0).rem_euclid(360.0) - 180.0) as f32;
                        self.component = Component::Real;
                    }
                    "lp" => {
                        ensure!((value as f32).is_finite(), "lp is too large");
                        self.first_order_phase = value as f32;
                        self.component = Component::Real;
                    }
                    "lb" => self.line_broadening = Some(value),
                    "fn" => self.fourier_points = Some(value as usize / 2),
                    _ => unreachable!(),
                }
                self.build_plot();
                Ok(format!("{parameter} = {value}"))
            }
        }
    }

    fn instrument(&mut self, ui: &mut egui::Ui) {
        ui.label(
            RichText::new("The instrument profile is saved for your workstation login.")
                .color(MUTED),
        );
        section().show(ui, |ui| {
            egui::Grid::new("instrument-fields")
                .spacing([16.0, 12.0])
                .show(ui, |ui| {
                    ui.label("Console family");
                    egui::ComboBox::from_id_salt("console")
                        .selected_text(self.draft.console.label())
                        .show_ui(ui, |ui| {
                            for family in ConsoleFamily::ALL {
                                ui.selectable_value(
                                    &mut self.draft.console,
                                    family,
                                    family.label(),
                                );
                            }
                        });
                    ui.end_row();
                    let mut runtime = self.draft.runtime.to_string_lossy().into_owned();
                    ui.label("VNMR installation");
                    if ui
                        .add(egui::TextEdit::singleline(&mut runtime).desired_width(290.0))
                        .changed()
                    {
                        self.draft.runtime = runtime.into();
                    }
                    ui.end_row();
                    ui.label("Console interface");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.draft.interface)
                            .hint_text("Use the installed console interface")
                            .desired_width(290.0),
                    );
                    ui.end_row();
                    ui.label("Console-network interface IPv4");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.draft.host_ip)
                            .hint_text("Use the installed console address")
                            .desired_width(290.0),
                    );
                    ui.end_row();
                    if self.draft.console.uses_tcp_broker() {
                        ui.label("Console IPv4 address");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.draft.inova_address)
                                .hint_text("IPv4 address of the console")
                                .desired_width(290.0),
                        );
                        ui.end_row();
                    }
                    if self.draft.console == ConsoleFamily::Inova || self.draft.console.is_dds() {
                        ui.label("Spinner limit (Hz)");
                        ui.add(egui::DragValue::new(&mut self.draft.inova_spinner_limit_hz)
                            .range(0..=i16::MAX as u16))
                            .on_hover_text("Set the installed spinner's calibrated limit. Zero uses the firmware limit.");
                        ui.end_row();
                    }
                    if self.draft.console == ConsoleFamily::Inova {
                        ui.label("CM MAS serial port");
                        let mut port = self.draft.inova_mas_port.to_string_lossy().into_owned();
                        if ui
                            .add(
                                egui::TextEdit::singleline(&mut port)
                                    .hint_text("Optional serial device path")
                                    .desired_width(290.0),
                            )
                            .changed()
                        {
                            self.draft.inova_mas_port = port.into();
                        }
                        ui.end_row();
                    }
                    if matches!(self.draft.console, ConsoleFamily::Inova | ConsoleFamily::Mr) {
                        ui.label("VNMR globals");
                        let mut globals = self.draft.inova_globals.to_string_lossy().into_owned();
                        if ui
                            .add(
                                egui::TextEdit::singleline(&mut globals)
                                    .hint_text("~/vnmrsys/global")
                                    .desired_width(290.0),
                            )
                            .changed()
                        {
                            self.draft.inova_globals = globals.into();
                        }
                        ui.end_row();
                    }
                });
            ui.add_space(7.0);
            ui.horizontal(|ui| {
                if ui.button("Load installed settings").clicked() {
                    match self.draft.detect() {
                        Ok(detected) => {
                            self.draft = detected;
                            self.last_error = None;
                        }
                        Err(error) => self.last_error = Some(format!("{error:#}")),
                    }
                }
                if ui
                    .add_enabled(
                        self.inova_job.is_none()
                            && self.acquisition_task.is_none()
                            && self.hardware_task.is_none(),
                        egui::Button::new("Save profile"),
                    )
                    .clicked()
                {
                    match self.draft.save() {
                        Ok(path) => {
                            self.profile = self.draft.clone();
                            self.hardware_snapshot = None;
                            self.hardware_diagnostics.clear();
                            self.hardware_lock_calibration.clear();
                            self.last_error = None;
                            self.notice = Some(format!("Profile saved to {}", path.display()));
                            self.refresh_report();
                        }
                        Err(error) => self.last_error = Some(format!("{error:#}")),
                    }
                }
                if ui.button("Check workstation").clicked() {
                    self.refresh_report();
                }
            });
        });
        ui.add_space(12.0);
        section().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.strong(&self.report.summary);
                if self.report_task.is_some() { ui.spinner(); }
                if ui.button("Copy Diagnostics").clicked() {
                    let mut diagnostics = format!("{}\n{}", self.report.summary, self.report.details);
                    if !self.acquisition_output.is_empty() {
                        diagnostics.push('\n');
                        diagnostics.push_str(&self.acquisition_output);
                    }
                    if !self.hardware_diagnostics.is_empty() {
                        diagnostics.push('\n');
                        diagnostics.push_str(&self.hardware_diagnostics);
                    }
                    ui.ctx().copy_text(diagnostics);
                }
            });
            ui.label(&self.report.details);
            if self.profile.console.uses_tcp_broker()
                && ui.add_enabled(self.acquisition_task.is_none() && self.inova_job.is_none() && self.hardware_task.is_none(), egui::Button::new("Test console heartbeat"))
                    .on_hover_text("Connect to the console experiment channel and report the response")
                    .clicked()
            {
                self.run_background(|profile| instrument::probe_tcp_console(&profile));
            }
            if self.profile.console.is_dds()
                && ui.add_enabled(self.hardware_available(), egui::Button::new("Read DDS console status")).clicked()
            {
                self.run_background(|profile| instrument::probe_dds_console(&profile));
            }
            if cfg!(feature = "reference-runtime") && !matches!(self.profile.console, ConsoleFamily::Offline | ConsoleFamily::Inova) && cfg!(target_os = "linux") {
                if ui.add_enabled(self.acquisition_task.is_none(), egui::Button::new("Start communications")).clicked() {
                    self.run_background(|profile| instrument::start_communications(&profile));
                }
                ui.label(RichText::new("For first-time console provisioning, run rustnmrj --provision on this workstation.").small().color(MUTED));
            }
        });
        if self.profile.console == ConsoleFamily::Inova || self.profile.console.is_dds() {
            ui.add_space(12.0);
            section().show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.strong("Console controls");
                    let available = self.hardware_available() && self.macro_task.is_none();
                    if ui
                        .add_enabled(available, egui::Button::new("Refresh status"))
                        .clicked()
                        && let Err(error) =
                            self.start_hardware(inova::control::Request::Status, None)
                    {
                        self.data_error(format!("{error:#}"));
                    }
                    if self.hardware_task.is_some() {
                        ui.spinner();
                    }
                });
                if let Some(status) = self.recent_hardware() {
                    ui.label(format!(
                        "State {} · FID {} · transients {}",
                        status.state, status.fid, status.transients
                    ));
                    ui.label(format!(
                        "Lock {} · level {}",
                        status.lock_state(),
                        status.lock_level
                    ));
                    ui.label(format!(
                        "Spin {} Hz · target {} Hz",
                        status.spin_hz, status.spin_target
                    ));
                    ui.label(format!(
                        "VT {} · target {}",
                        inova::control::Snapshot::temp_label(status.temp),
                        inova::control::Snapshot::temp_label(status.temp_target),
                    ));
                    ui.label(format!(
                        "Sample {} · eject air {}",
                        if status.sample_detected() {
                            "detected"
                        } else {
                            "sensor clear"
                        },
                        if status.eject_air() { "on" } else { "off" },
                    ));
                    ui.horizontal(|ui| {
                        let simulator = if self.profile.console.is_dds() {
                            self.profile.dds_interface()
                        } else {
                            self.profile.tcp_console_target()
                        }
                        .is_ok_and(|address| address.is_loopback());
                        let ready = simulator
                            && self.hardware_available()
                            && self.macro_task.is_none()
                            && status.state == 10;
                        if ui
                            .add_enabled(ready, egui::Button::new("Lock On"))
                            .clicked()
                        {
                            self.run_command("sethw('lock','on')", true);
                        }
                        if ui
                            .add_enabled(ready, egui::Button::new("Lock Off"))
                            .clicked()
                        {
                            self.run_command("sethw('lock','off')", true);
                        }
                        if ui
                            .add_enabled(
                                ready
                                    && (self.profile.console == ConsoleFamily::Inova
                                        || !status.eject_air())
                                    && status.spin_hz == 0
                                    && status.spin_target == 0,
                                egui::Button::new("Eject"),
                            )
                            .clicked()
                        {
                            self.run_command("eject", true);
                        }
                        if ui
                            .add_enabled(
                                ready
                                    && (self.profile.console == ConsoleFamily::Inova
                                        || (status.eject_air()
                                            && status.spin_hz == 0
                                            && status.spin_target == 0)),
                                egui::Button::new("Insert"),
                            )
                            .clicked()
                        {
                            self.run_command("insert", true);
                        }
                    });
                }
                if !self.hardware_diagnostics.is_empty() {
                    ui.label(
                        RichText::new(&self.hardware_diagnostics)
                            .monospace()
                            .small(),
                    );
                }
            });
        }
        if !self.acquisition_output.is_empty() {
            ui.add_space(10.0);
            ui.label(RichText::new(&self.acquisition_output).monospace().small());
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        if ctx.input(|input| input.viewport().close_requested()) && self.inova_job.is_some() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.request_close(ctx);
        }
        self.poll(ctx);
        if let Some(path) = ctx.input(|input| {
            input
                .raw
                .dropped_files
                .iter()
                .find_map(|file| file.path.clone())
        }) {
            self.open_dataset(path, 0);
        }
        self.show_workspace(ctx);
    }
}

fn check_console(profile: &Profile, archive: Option<&Dataset>) -> anyhow::Result<()> {
    let mut session = console::Session::start(profile, archive)?;
    let start = std::time::Instant::now();
    let mut sent = false;
    let marker = session.workspace.join("exp1/rust-console-probe");
    loop {
        session.poll();
        if session.ready && !sent {
            session.send(
                "write('file',curexp+'/rust-console-probe','VNMR command console working')",
            )?;
            if archive.is_some() {
                session.send("ft")?;
            }
            session.close_input();
            sent = true;
        }
        if session.is_closed() {
            break;
        }
        anyhow::ensure!(
            start.elapsed() < Duration::from_secs(20),
            "VNMR command check did not finish: {}",
            session.transcript
        );
        thread::sleep(Duration::from_millis(50));
    }
    anyhow::ensure!(
        std::fs::read_to_string(&marker)
            .is_ok_and(|text| text.trim() == "VNMR command console working"),
        "VNMR did not execute the test command:\n{}",
        session.transcript
    );
    if archive.is_some() {
        let spectrum = Dataset::open(&session.workspace.join("exp1/datdir/data"))?;
        anyhow::ensure!(
            spectrum.header.is_spectrum(),
            "Native ft did not produce a spectrum"
        );
    }
    println!(
        "The persistent VNMR command session executed its test commands in {}",
        session.workspace.display()
    );
    Ok(())
}

fn section() -> Frame {
    Frame::new()
        .fill(SURFACE)
        .stroke(egui::Stroke::new(1.0_f32, BORDER))
        .corner_radius(4)
        .inner_margin(10)
}

fn fourier_size(dataset: &Dataset) -> Option<usize> {
    let value = dataset.params.number("fn")?;
    ((2.0..=1_048_576.0).contains(&value)
        && value.fract() == 0.0
        && (value as usize).is_power_of_two())
    .then_some(value as usize / 2)
}

fn example_path() -> Option<PathBuf> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/common/fidlib/fid1d.fid");
    path.is_dir().then_some(path)
}
