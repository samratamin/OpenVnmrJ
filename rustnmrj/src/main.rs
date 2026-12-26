mod appdirs;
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
mod three_d;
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
    if first.as_deref() == Some(std::ffi::OsStr::new("--check-setup")) {
        let result = (|| -> anyhow::Result<()> {
            let runtime = args.next();
            let mut profile = if runtime.is_some() {
                Profile::load().unwrap_or_default()
            } else {
                Profile::load()?
            };
            if let Some(runtime) = runtime {
                profile.runtime = PathBuf::from(runtime);
                if profile.console == ConsoleFamily::Offline
                    && let Ok(detected) = profile.detect()
                {
                    profile = detected;
                }
            }
            anyhow::ensure!(
                args.next().is_none(),
                "Usage: rustnmrj --check-setup [VNMR_INSTALLATION]"
            );
            let report = instrument::check_setup(&profile);
            println!("{}\n{}", report.summary, report.details);
            Ok(())
        })();
        if let Err(error) = result {
            eprintln!("{error:#}");
            std::process::exit(1);
        }
        return Ok(());
    }
    if first.as_deref() == Some(std::ffi::OsStr::new("--provision")) {
        if let Err(error) = Profile::load().and_then(|profile| instrument::provision(&profile)) {
            eprintln!("{error:#}");
            std::process::exit(1);
        }
        return Ok(());
    }
    let inspect_example = first.as_deref() == Some(std::ffi::OsStr::new("--inspect-example"));
    if inspect_example || first.as_deref() == Some(std::ffi::OsStr::new("--inspect")) {
        let path = if inspect_example {
            example_path().ok_or_else(|| {
                anyhow::anyhow!(
                    "The example FID is missing from {}",
                    desktop_assets().display()
                )
            })
        } else {
            args.next()
                .map(PathBuf::from)
                .ok_or_else(|| anyhow::anyhow!("Usage: rustnmrj --inspect PATH"))
        };
        let result = path.and_then(|path| {
            let dataset = Dataset::open(&path)?;
            let trace = dataset.trace(0)?;
            if inspect_example {
                println!("Example FID at {}", path.display());
            }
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
    if first.as_deref() == Some(std::ffi::OsStr::new("--getplane")) {
        let result = (|| -> anyhow::Result<()> {
            let usage =
                || anyhow::anyhow!("Usage: rustnmrj --getplane INPUT OUTPUT [f1f2|f1f3|f2f3|xall]");
            let source = args.next().map(PathBuf::from).ok_or_else(usage)?;
            let output = args.next().map(PathBuf::from).ok_or_else(usage)?;
            let selection = args
                .next()
                .map(|value| value.into_string().map_err(|_| usage()))
                .transpose()?
                .unwrap_or_else(|| "xall".to_owned());
            if args.next().is_some() {
                return Err(usage());
            }
            let types = if selection == "xall" {
                three_d::Plane::ALL.to_vec()
            } else {
                vec![three_d::Plane::parse(&selection).ok_or_else(usage)?]
            };
            let directory = three_d::extract_planes(&source, &output, &types)?;
            println!("{}", directory.display());
            Ok(())
        })();
        if let Err(error) = result {
            eprintln!("{error:#}");
            std::process::exit(1);
        }
        return Ok(());
    }
    if first.as_deref() == Some(std::ffi::OsStr::new("--ft3d")) {
        let result = (|| -> anyhow::Result<()> {
            let usage = || anyhow::anyhow!("Usage: rustnmrj --ft3d EXPERIMENT OUTPUT [t1t2|t2t1]");
            let source = args.next().map(PathBuf::from).ok_or_else(usage)?;
            let output = args.next().map(PathBuf::from).ok_or_else(usage)?;
            let order = args
                .next()
                .map(|order| order.into_string().map_err(|_| usage()))
                .transpose()?;
            if args.next().is_some() {
                return Err(usage());
            }
            let dataset = Dataset::open(&source)?;
            let volume = three_d::Volume::transform(&dataset, &dataset.params, order.as_deref())?;
            volume.save_data(&output, false)?;
            println!("{}", output.display());
            Ok(())
        })();
        if let Err(error) = result {
            eprintln!("{error:#}");
            std::process::exit(1);
        }
        return Ok(());
    }
    if first.as_deref() == Some(std::ffi::OsStr::new("--make-3d-coef")) {
        let result = (|| -> anyhow::Result<()> {
            let usage =
                || anyhow::anyhow!("Usage: rustnmrj --make-3d-coef PROCPAR OUTPUT [t1t2|t2t1]");
            let source = args.next().map(PathBuf::from).ok_or_else(usage)?;
            let output = args.next().map(PathBuf::from).ok_or_else(usage)?;
            let order = args
                .next()
                .map(|order| order.into_string().map_err(|_| usage()))
                .transpose()?;
            if args.next().is_some() {
                return Err(usage());
            }
            let params = fid::Parameters::open(&source)?;
            three_d::make_coefficient_file(&params, order.as_deref(), &output)?;
            println!("{}", output.display());
            Ok(())
        })();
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
    if let Some(
        command @ ("--inspect-inova-experiment"
        | "--inspect-mercury-experiment"
        | "--inspect-mercury-acqproc-experiment"),
    ) = first.as_deref().and_then(std::ffi::OsStr::to_str)
    {
        let console = if command == "--inspect-inova-experiment" {
            ConsoleFamily::Inova
        } else {
            ConsoleFamily::Mercury
        };
        let paths: Vec<_> = args.map(PathBuf::from).collect();
        let result = match paths.as_slice() {
            [experiment, runtime, globals] if command == "--inspect-mercury-acqproc-experiment" => {
                psg::inspect_mercury_acqproc(experiment, runtime, globals)
            }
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
    dataset: std::sync::Arc<Dataset>,
    index: u64,
    fid: Trace,
    spectrum: Option<Vec<Complex32>>,
    new_archive: bool,
    transformed: bool,
    notes: String,
}

struct PsgCurrentOrigin {
    path: PathBuf,
    bytes: std::sync::Arc<[u8]>,
    recipe: BTreeMap<String, Value>,
    active: BTreeMap<String, bool>,
    macro_reply: Option<(macro_task::Reply, Option<magic::ReturnSlots>)>,
}

struct RecalledParameters {
    path: PathBuf,
    parameters: fid::Parameters,
    bytes: std::sync::Arc<[u8]>,
    notes: String,
}

impl RecalledParameters {
    fn from_bytes(path: PathBuf, bytes: Vec<u8>, notes: String) -> anyhow::Result<Self> {
        use anyhow::Context;
        let parameters = fid::Parameters::load_bytes(&bytes)
            .with_context(|| format!("Reading {}", path.display()))?;
        Ok(Self {
            path,
            parameters,
            bytes: bytes.into(),
            notes,
        })
    }
}

struct ParameterRecords {
    parameters: fid::Parameters,
    bytes: std::sync::Arc<[u8]>,
}

impl ParameterRecords {
    fn load(bytes: Vec<u8>) -> anyhow::Result<Self> {
        let parameters = fid::Parameters::load_bytes(&bytes)?;
        Ok(Self {
            parameters,
            bytes: bytes.into(),
        })
    }
}

struct Processed2d {
    spectrum: two_d::Spectrum,
    contours: contour::Contours,
    current: Option<CurrentAfter2d>,
    plane: Option<SelectedPlaneDisplay>,
}

struct SelectedPlaneDisplay {
    selection: DisplayedPlane,
    current: Option<RecalledParameters>,
    replaced: Vec<String>,
    processed: ParameterRecords,
}

struct DisplayedPlane {
    root: PathBuf,
    plane: three_d::Plane,
    index: usize,
    trace: String,
    parameters: fid::Parameters,
}

struct CurrentAfter2d {
    source: std::sync::Arc<fid::Dataset>,
    parameters: RecalledParameters,
    processed: ParameterRecords,
    restore_acquisition: bool,
}

enum SavedOutput {
    Archive(PathBuf),
    Volume(PathBuf),
    Planes {
        source: PathBuf,
        directory: PathBuf,
        plane: three_d::Plane,
    },
}

struct App {
    workspace: WorkspaceUi,
    profile: Profile,
    user_directory: Option<PathBuf>,
    draft: Profile,
    report: Report,
    setup_report: Option<Report>,
    last_error: Option<String>,
    notice: Option<String>,
    loaded: Option<LoadedTrace>,
    processed_parameters: Option<ParameterRecords>,
    temporary_parameters: Option<ParameterRecords>,
    user_parameters: Option<RecalledParameters>,
    data_task: Option<Receiver<Result<LoadedTrace, String>>>,
    save_task: Option<Receiver<Result<SavedOutput, String>>>,
    volume_source: Option<PathBuf>,
    displayed_plane: Option<DisplayedPlane>,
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
    setup_report_task: Option<Receiver<Report>>,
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
    inova_template: Option<RecalledParameters>,
    current_after_fourier: Option<RecalledParameters>,
    inova_job: Option<native_acquisition::Job>,
    psg_current_origin: Option<PsgCurrentOrigin>,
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
        let mut app = Self::with_profile(profile, creation.egui_ctx.clone());
        app.last_error = last_error;
        app.refresh_report();
        if let Some(path) = path.or_else(example_path) {
            app.open_dataset(path, 0);
        }
        app
    }

    fn with_profile(profile: Profile, ui_context: egui::Context) -> Self {
        Self {
            workspace: WorkspaceUi::default(),
            report: Report {
                summary: "Checking host".into(),
                details: String::new(),
                ready: false,
            },
            draft: profile.clone(),
            profile,
            user_directory: appdirs::user_directory(),
            last_error: None,
            notice: None,
            loaded: None,
            processed_parameters: None,
            temporary_parameters: None,
            user_parameters: None,
            data_task: None,
            save_task: None,
            volume_source: None,
            displayed_plane: None,
            two_d_task: None,
            two_d_spectrum: None,
            contours: None,
            contour_visible: false,
            contour_id: 0,
            contour_level: 0,
            contour_negative: true,
            macro_task: None,
            ui_context,
            recipe_active: BTreeMap::new(),
            recipe: BTreeMap::new(),
            acquisition_task: None,
            hardware_task: None,
            hardware_snapshot: None,
            hardware_diagnostics: String::new(),
            hardware_lock_calibration: BTreeMap::new(),
            report_task: None,
            setup_report_task: None,
            setup_report: None,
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
            current_after_fourier: None,
            inova_job: None,
            psg_current_origin: None,
            latest_native_fid: None,
            close_after_abort: false,
            acquisition_output: String::new(),
            transcript: String::new(),
            command_input: String::new(),
            command_history: Vec::new(),
            history_position: 0,
        }
    }

    fn open_dataset(&mut self, path: PathBuf, index: u64) {
        if self.processing() {
            return;
        }
        if path.extension().is_some_and(|extension| extension == "par") && path.is_dir() {
            match self.recall_parameters(path.join("procpar"), true) {
                Ok(message) => {
                    self.loaded = None;
                    self.displayed_plane = None;
                    self.two_d_spectrum = None;
                    self.contours = None;
                    self.contour_visible = false;
                    self.curve = Curve::default();
                    self.notice = Some(message);
                }
                Err(error) => self.data_error(format!("{error:#}")),
            }
            return;
        }
        self.load_view(path, index, None, None, true, false);
    }

    fn recall_parameters(
        &mut self,
        procpar: PathBuf,
        show_parameters: bool,
    ) -> anyhow::Result<String> {
        use anyhow::{Context, ensure};
        let directory = procpar
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let procpar = directory
            .canonicalize()
            .with_context(|| format!("Open VNMR parameter directory {}", directory.display()))?
            .join(
                procpar
                    .file_name()
                    .context("Missing VNMR parameter filename")?,
            );
        anyhow::ensure!(
            !archive::requires_record_restore(&procpar)?,
            "VFS and regulated record retrieval require the original restore path"
        );
        let bytes = fid::Parameters::read_bytes(&procpar)?;
        let notes = experiment_notes(procpar.parent().unwrap_or(directory));
        let current = RecalledParameters::from_bytes(procpar.clone(), bytes, notes)?;
        ensure!(
            !current.parameters.is_empty(),
            "No VNMR parameters in {}",
            procpar.display()
        );
        let message = format!("Recalled parameters from {}", procpar.display());
        if let Some(directory) = procpar.parent() {
            self.workspace.follow_archive(directory);
        }
        if show_parameters {
            self.workspace.show_acquisition_parameters();
        }
        self.inova_template = Some(current);
        self.compiled_program = None;
        self.recipe.clear();
        self.recipe_active.clear();
        self.line_broadening = None;
        self.fourier_points = None;
        self.last_error = None;
        Ok(message)
    }

    fn processed_parameters(&self) -> Option<&fid::Parameters> {
        self.processed_parameters
            .as_ref()
            .map(|processed| &processed.parameters)
            .or_else(|| self.loaded.as_ref().map(|view| &view.dataset.params))
    }

    fn processed_parameter_bytes(&self) -> Option<&[u8]> {
        if let Some(processed) = &self.processed_parameters {
            Some(&processed.bytes)
        } else {
            self.loaded.as_ref()?.dataset.parameter_bytes.as_deref()
        }
    }

    fn current_parameters(&self) -> Option<&fid::Parameters> {
        self.inova_template
            .as_ref()
            .map(|current| &current.parameters)
            .or_else(|| self.loaded.as_ref().map(|view| &view.dataset.params))
    }

    fn current_parameter_snapshot(&self) -> Option<(&std::sync::Arc<[u8]>, &str)> {
        if let Some(current) = &self.inova_template {
            Some((&current.bytes, &current.notes))
        } else {
            let loaded = self.loaded.as_ref()?;
            Some((loaded.dataset.parameter_bytes.as_ref()?, &loaded.notes))
        }
    }

    fn capture_psg_current_origin(
        &self,
        path: PathBuf,
        bytes: std::sync::Arc<[u8]>,
    ) -> PsgCurrentOrigin {
        PsgCurrentOrigin {
            path,
            bytes,
            recipe: self.recipe.clone(),
            active: self.recipe_active.clone(),
            macro_reply: None,
        }
    }

    fn apply_psg_current_edits(
        &mut self,
        origin: &PsgCurrentOrigin,
        edits: psg::custom::AcquisitionEdits,
    ) -> anyhow::Result<bool> {
        use fid::{EditedRecord, edit_record};
        let Some((snapshot, notes)) = self.current_parameter_snapshot() else {
            return Ok(false);
        };
        if self.current_procpar().as_ref() != Some(&origin.path)
            || !std::sync::Arc::ptr_eq(&origin.bytes, snapshot)
        {
            return Ok(false);
        }
        let mut bytes = snapshot.to_vec();
        let mut changed = Vec::new();
        for (name, value) in edits {
            if self.recipe.get(name) != origin.recipe.get(name)
                || self.recipe_active.get(name) != origin.active.get(name)
            {
                continue;
            }
            bytes = match edit_record(&bytes, name, value.record_edit())? {
                EditedRecord::Changed(revised) => revised,
                _ => anyhow::bail!("Missing CURRENT PSG parameter {name}"),
            };
            changed.push(name.to_owned());
        }
        if !changed.is_empty() {
            self.apply_current_parameter_records(
                origin.path.clone(),
                bytes,
                notes.to_owned(),
                changed,
            )?;
        }
        Ok(true)
    }

    fn finish_psg_current_edits(&mut self, edits: psg::custom::AcquisitionEdits) {
        let Some(origin) = self.psg_current_origin.take() else {
            return;
        };
        let updated = self.apply_psg_current_edits(&origin, edits);
        if let Err(error) = &updated {
            self.append_inova_output(&format!("CURRENT PSG parameter update: {error:#}"));
        }
        if let Some((reply, values)) = origin.macro_reply {
            let result = updated.and_then(|same_workspace| {
                anyhow::ensure!(
                    same_workspace,
                    "The VNMR workspace changed while compiling go"
                );
                Ok(values)
            });
            let _ = reply.send(result);
        }
    }

    fn fail_pending_psg_macro(&mut self, reason: &str) {
        if let Some(origin) = self.psg_current_origin.take()
            && let Some((reply, _)) = origin.macro_reply
        {
            let _ = reply.send(Err(anyhow::anyhow!("{reason}")));
        }
    }

    fn current_procpar(&self) -> Option<PathBuf> {
        self.inova_template
            .as_ref()
            .map(|current| current.path.clone())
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
        require_parameters: bool,
    ) {
        let opened = self
            .loaded
            .as_ref()
            .filter(|view| !new_archive && view.dataset.data_path == path)
            .map(|view| view.dataset.clone());
        let (sender, receiver) = mpsc::channel();
        self.current_after_fourier = None;
        self.data_task = Some(receiver);
        self.last_error = None;
        thread::spawn(move || {
            let result = (|| -> anyhow::Result<LoadedTrace> {
                let dataset = if let Some(opened) = opened {
                    opened
                } else {
                    let path = path.canonicalize().unwrap_or(path);
                    std::sync::Arc::new(Dataset::open(&path)?)
                };
                if require_parameters {
                    if let Some(error) = &dataset.metadata_error {
                        anyhow::bail!("{error}");
                    }
                    anyhow::ensure!(
                        !dataset.params.is_empty(),
                        "No VNMR parameters in {}",
                        dataset.directory.display()
                    );
                }
                let fid = dataset.trace(index)?;
                let points = if new_archive {
                    fourier_size(&dataset.params)
                } else {
                    points
                };
                let transformed = recipe.is_some() && fid.complex && fid.points.len() > 1;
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
                let notes = experiment_notes(notes_directory);
                Ok(LoadedTrace {
                    dataset,
                    notes,
                    index,
                    fid,
                    spectrum,
                    new_archive,
                    transformed,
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

    fn check_draft_setup(&mut self) {
        let draft = self.draft.clone();
        let (sender, receiver) = mpsc::channel();
        self.setup_report_task = Some(receiver);
        thread::spawn(move || {
            let _ = sender.send(instrument::check_setup(&draft));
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

    fn dds_experiment(
        &self,
        procpar: PathBuf,
        edits: BTreeMap<String, f64>,
    ) -> anyhow::Result<ddr::DdsExperiment> {
        Ok(ddr::DdsExperiment {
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
            let (source, parameters) = if let Some(bundle) =
                program.or_else(|| self.compiled_program.clone())
            {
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
                (native_acquisition::Source::Bundle(bundle), None)
            } else {
                let procpar = self
                    .current_procpar()
                    .context("Open a VNMR experiment or parameter set before go")?;
                let (parameters, _) = self
                    .current_parameter_snapshot()
                    .context("Open or recall a valid VNMR parameter set before go")?;
                let parameters = parameters.clone();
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
                let source = if console.is_dds() {
                    native_acquisition::Source::DdsExperiment(self.dds_experiment(procpar, edits)?)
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
                };
                (source, Some(parameters))
            };
            self.acquisition_output.clear();
            self.last_error = None;
            self.hardware_snapshot = None;
            self.psg_current_origin = match (&source, &parameters) {
                (native_acquisition::Source::DdsExperiment(experiment), Some(bytes)) => {
                    Some(self.capture_psg_current_origin(experiment.procpar.clone(), bytes.clone()))
                }
                _ => None,
            };
            self.inova_job = Some(native_acquisition::Job::start(
                address, console, source, folder, parameters,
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
                Ok(NativeAcquisitionEvent::DdsCompiled(labels)) => {
                    self.finish_psg_current_edits(labels);
                }
                Ok(NativeAcquisitionEvent::Complete(result)) => {
                    self.inova_job = None;
                    if self.psg_current_origin.is_some() {
                        let reason = match &result {
                            Ok(outcome) => outcome.message.clone(),
                            Err(error) => format!("{error:#}"),
                        };
                        self.fail_pending_psg_macro(&reason);
                    }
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
                    let reason =
                        "The acquisition worker stopped before confirming the console state";
                    self.fail_pending_psg_macro(reason);
                    self.data_error(reason.into());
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
                Ok(Ok(saved)) => {
                    self.save_task = None;
                    let message = match saved {
                        SavedOutput::Archive(path) => {
                            format!("Saved VNMR archive to {}", path.display())
                        }
                        SavedOutput::Volume(path) => {
                            let root = path.parent().and_then(Path::parent);
                            self.volume_source = root.map(Path::to_owned);
                            self.remember_3d_path(root);
                            format!("Saved VNMR 3D volume to {}", path.display())
                        }
                        SavedOutput::Planes {
                            source,
                            directory: path,
                            plane,
                        } => {
                            self.volume_source = Some(source);
                            self.remember_3d_path(path.parent());
                            self.recipe.insert(
                                "plane".into(),
                                magic::Value::Text(plane.name().to_owned()),
                            );
                            format!("Extracted VNMR planes to {}", path.display())
                        }
                    };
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
                    let current_after_fourier = self.current_after_fourier.take();
                    match result {
                        Ok(loaded) => {
                            if loaded.new_archive {
                                self.inova_template = None;
                                self.compiled_program = None;
                                let params = &loaded.dataset.params;
                                self.phase =
                                    zero_order_phase(params.number("rp").unwrap_or_default());
                                self.first_order_phase =
                                    params.number("lp").unwrap_or_default() as f32;
                                self.volume_source = None;
                                self.recipe.clear();
                                self.recipe_active.clear();
                                self.processed_parameters = None;
                                self.displayed_plane = None;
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
                            if loaded.transformed {
                                let acquired_parameter =
                                    |name: &String| loaded.dataset.params.group(name) == Some(2);
                                self.recipe.retain(|name, _| !acquired_parameter(name));
                                self.recipe_active
                                    .retain(|name, _| !acquired_parameter(name));
                            }
                            if loaded.transformed
                                && let Some(current) = current_after_fourier
                            {
                                self.inova_template = Some(current);
                                let parameters = self.processing_parameters(&loaded.dataset.params);
                                self.phase =
                                    zero_order_phase(parameters.number("rp").unwrap_or_default());
                                self.first_order_phase =
                                    parameters.number("lp").unwrap_or_default() as f32;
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
                    self.current_after_fourier = None;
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
                    let restored = processed.current.is_some();
                    if let Some(current) = processed.current {
                        if self.loaded.as_ref().is_none_or(|loaded| {
                            !std::sync::Arc::ptr_eq(&loaded.dataset, &current.source)
                        }) {
                            self.data_error("The active FID changed during 2D processing".into());
                            return;
                        }
                        let old_value = |name: &String| {
                            matches!(name.as_str(), "fn" | "fn1" | "lvl" | "tlt")
                                || current.restore_acquisition
                                    && current.processed.parameters.group(name) == Some(2)
                        };
                        self.recipe.retain(|name, _| !old_value(name));
                        self.recipe_active.retain(|name, _| !old_value(name));
                        self.fourier_points = None;
                        self.line_broadening = None;
                        self.inova_template = Some(current.parameters);
                        self.processed_parameters = Some(current.processed);
                    }
                    if let Some(selected) = processed.plane {
                        let plane = selected.selection;
                        if let Some(current) = selected.current {
                            for name in selected.replaced {
                                self.recipe.remove(&name);
                                self.recipe_active.remove(&name);
                            }
                            self.fourier_points = None;
                            self.line_broadening = None;
                            self.inova_template = Some(current);
                            self.compiled_program = None;
                        }
                        for name in ["index2", "planeno"] {
                            self.recipe
                                .insert(name.into(), magic::Value::Real(plane.index as f64));
                        }
                        self.recipe.insert(
                            "plane".into(),
                            magic::Value::Text(plane.plane.name().to_owned()),
                        );
                        self.recipe
                            .insert("trace".into(), magic::Value::Text(plane.trace.clone()));
                        self.processed_parameters = Some(selected.processed);
                        self.displayed_plane = Some(plane);
                        self.notice = Some("VNMR 3D plane selected".into());
                    } else {
                        if restored {
                            self.displayed_plane = None;
                        }
                        self.notice = Some("2D transform complete".into());
                    }
                    self.two_d_spectrum = Some(processed.spectrum);
                    self.contours = Some(processed.contours);
                    self.contour_visible = true;
                    self.contour_id = self.contour_id.wrapping_add(1);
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
        if let Some(task) = &self.setup_report_task {
            match task.try_recv() {
                Ok(result) => {
                    self.setup_report = Some(result);
                    self.setup_report_task = None;
                }
                Err(TryRecvError::Disconnected) => self.setup_report_task = None,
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
            || self.setup_report_task.is_some()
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

    fn processing_parameters(&self, acquired: &fid::Parameters) -> fid::Parameters {
        let mut parameters = acquired.clone();
        let current = self
            .inova_template
            .as_ref()
            .map(|current| &current.parameters);
        if let Some(current) = current {
            parameters.overlay_processing(current);
        }
        let is_processing = |name: &str| {
            current
                .and_then(|current| current.group(name))
                .or_else(|| acquired.group(name))
                .is_none_or(fid::processing_group)
        };
        for (name, value) in &self.recipe {
            if is_processing(name) {
                parameters.set(name, value.display());
            }
        }
        for (name, active) in &self.recipe_active {
            if is_processing(name) {
                parameters.set_active(name, *active);
            }
        }
        parameters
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
        let current = self
            .inova_template
            .as_ref()
            .map(|current| (current.path.clone(), current.bytes.clone()));
        let source = match kind {
            archive::Kind::Fid => {
                let mut source = self
                    .loaded
                    .as_ref()
                    .context("Open a VNMR FID before using svf")?
                    .dataset
                    .fid_archive_source()?;
                if let Some(processed) = &self.processed_parameters {
                    source.parameter_bytes = Some(processed.bytes.clone());
                }
                source.current = current;
                source
            }
            archive::Kind::Parameters => archive::Source {
                procpar: self
                    .current_procpar()
                    .context("Open a VNMR experiment before using svp")?,
                parameter_bytes: self
                    .loaded
                    .as_ref()
                    .and_then(|view| view.dataset.parameter_bytes.clone()),
                fid: None,
                current,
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
        if let Some(loaded) = &self.loaded
            && self.inova_template.is_none()
        {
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
                    edits.entry(name.to_owned()).or_insert(Value::Real(value));
                }
            }
        }
        let mut active = self.recipe_active.clone();
        if kind == archive::Kind::Fid
            && let Some(current) = &self.inova_template
        {
            let is_processing = |name: &String| {
                current
                    .parameters
                    .group(name)
                    .is_none_or(fid::processing_group)
            };
            edits.retain(|name, _| is_processing(name));
            active.retain(|name, _| is_processing(name));
        }
        let (send, receive) = mpsc::channel();
        self.save_task = Some(receive);
        self.last_error = None;
        let target = destination.clone();
        thread::spawn(move || {
            let result = source
                .save(&target, &options, &edits, &active)
                .map(SavedOutput::Archive)
                .map_err(|error| format!("{error:#}"));
            let _ = send.send(result);
        });
        Ok(Some(destination))
    }

    fn remember_3d_path(&mut self, root: Option<&Path>) {
        if let Some(root) = root {
            self.recipe.insert(
                "path3d".into(),
                magic::Value::Text(root.to_string_lossy().into_owned()),
            );
        }
    }

    fn extract_3d_planes(
        &mut self,
        input: Option<PathBuf>,
        output: Option<PathBuf>,
        planes: Vec<three_d::Plane>,
    ) -> anyhow::Result<()> {
        use anyhow::{Context, ensure};
        ensure!(!self.processing(), "A VNMR data operation is still running");
        let default_plane = planes
            .iter()
            .max()
            .copied()
            .context("Select a VNMR plane type")?;
        let input = input
            .or_else(|| self.volume_source.clone())
            .or_else(|| {
                self.read_parameter("path3d", 1).ok().and_then(|value| {
                    value
                        .text()
                        .ok()
                        .filter(|value| !value.is_empty())
                        .map(PathBuf::from)
                })
            })
            .context("Supply the processed 3D data directory to getplane")?;
        let output = output.unwrap_or_else(|| input.clone());
        let (send, receive) = mpsc::channel();
        self.save_task = Some(receive);
        self.last_error = None;
        self.notice = Some("Extracting VNMR 3D planes…".into());
        thread::spawn(move || {
            let result = three_d::extract_planes(&input, &output, &planes)
                .map(|directory| SavedOutput::Planes {
                    source: input,
                    directory,
                    plane: default_plane,
                })
                .map_err(|error| format!("{error:#}"));
            let _ = send.send(result);
        });
        Ok(())
    }

    fn show_3d_plane(
        &mut self,
        plane: three_d::Plane,
        index: usize,
        keep_parameters: bool,
        root: Option<PathBuf>,
    ) -> anyhow::Result<()> {
        use anyhow::{Context, ensure};
        ensure!(!self.processing(), "A VNMR data operation is still running");
        let root = root
            .or_else(|| {
                self.read_parameter("path3d", 1).ok().and_then(|value| {
                    value
                        .text()
                        .ok()
                        .filter(|path| !path.is_empty())
                        .map(PathBuf::from)
                })
            })
            .context("Run getplane before selecting a VNMR 3D plane")?;
        let keep_parameters = keep_parameters
            && self
                .displayed_plane
                .as_ref()
                .is_some_and(|plane| plane.root == root);
        let current = self
            .current_procpar()
            .map(|path| {
                self.current_parameter_records()
                    .map(|(bytes, notes)| (path, bytes, notes))
            })
            .transpose()?;
        let prior_processed = self.processed_parameter_bytes().map(ToOwned::to_owned);
        let trace = self.read_parameter("trace", 1).ok();
        let (send, receive) = mpsc::channel();
        self.two_d_task = Some(receive);
        self.last_error = None;
        self.notice = Some("Reading VNMR 3D plane…".into());
        thread::spawn(move || {
            let result = (|| {
                let data = three_d::select_plane(&root, plane, index)?;
                let [first, second, _] = plane.axes().map(|axis| ["f1", "f2", "f3"][axis]);
                let trace = trace
                    .as_ref()
                    .and_then(|trace| trace.text().ok())
                    .or_else(|| data.parameters.text("trace"))
                    .filter(|&trace| keep_parameters || trace == first || trace == second)
                    .unwrap_or(first)
                    .to_owned();
                let reversed = trace == "f1";
                let mut spectrum = two_d::Spectrum::from_reduced_plane(plane, &data, reversed)?;
                let macro_value = |name: &str| {
                    name == "macro"
                        || matches!(name.as_bytes(), [b'r', b'1'..=b'7'] | [b'n', b'1'..=b'3'])
                };
                let accepts = |name: &str, group| {
                    let phase = matches!(name, "rp" | "lp" | "rp1" | "lp1" | "rp2" | "lp2");
                    let partial_window = ["rfl", "rfp", "sp", "wp"].into_iter().any(|prefix| {
                        let axis = name.strip_prefix(prefix).and_then(|suffix| match suffix {
                            "" => Some(0),
                            "1" => Some(1),
                            "2" => Some(2),
                            _ => None,
                        });
                        axis.is_some_and(|axis| {
                            data.parameters
                                .text("ptspec3d")
                                .and_then(|flags| flags.as_bytes().get(axis))
                                == Some(&b'y')
                        })
                    });
                    !macro_value(name) && (matches!(group, 2 | 3) || phase || partial_window)
                };
                let (current, display, replaced) = match (keep_parameters, current) {
                    (true, Some((path, bytes, notes))) => {
                        let current = RecalledParameters::from_bytes(path, bytes, notes)?;
                        (None, current.parameters, Vec::new())
                    }
                    (_, base) => {
                        let (path, bytes, notes) = if let Some((path, bytes, notes)) = base {
                            let bytes = fid::overlay_archive_records(
                                &bytes,
                                &data.parameter_bytes,
                                accepts,
                            )?;
                            (path, bytes, notes)
                        } else {
                            (
                                root.join("extr/procpar3d"),
                                data.parameter_bytes.clone(),
                                String::new(),
                            )
                        };
                        let current = RecalledParameters::from_bytes(path, bytes, notes)?;
                        let display = current.parameters.clone();
                        let replaced = data
                            .parameters
                            .iter()
                            .filter_map(|(name, _)| {
                                accepts(name, data.parameters.group(name).unwrap_or(0))
                                    .then(|| name.to_owned())
                            })
                            .collect();
                        (Some(current), display, replaced)
                    }
                };
                spectrum.display_axes(&data.parameters, &display)?;
                let contours = contour::Contours::from_spectrum(&spectrum);
                let mut processed = prior_processed.unwrap_or_else(|| data.parameter_bytes.clone());
                if !keep_parameters {
                    processed =
                        fid::overlay_archive_records(&processed, &data.parameter_bytes, accepts)?;
                    if let Some(display_records) = &current {
                        processed = fid::overlay_archive_records(
                            &processed,
                            &display_records.bytes,
                            |name, _| macro_value(name),
                        )?;
                    }
                }
                let selectors = [
                    ("index2", Value::Real(index as f64)),
                    ("planeno", Value::Real(index as f64)),
                    ("plane", Value::Text(plane.name().to_owned())),
                    ("trace", Value::Text(trace.clone())),
                ];
                let parsed = fid::Parameters::load_bytes(&processed)?;
                for (name, value) in &selectors {
                    if parsed.values(name).is_some() {
                        continue;
                    }
                    use fid::{EditedRecord, RecordEdit, edit_record};
                    let kind = if matches!(value, Value::Text(_)) {
                        "string"
                    } else {
                        "integer"
                    };
                    if let EditedRecord::Changed(bytes) = edit_record(
                        &processed,
                        name,
                        RecordEdit::Create {
                            kind,
                            initial: Some(value),
                        },
                    )? {
                        processed = bytes;
                    }
                }
                let activation = selectors
                    .iter()
                    .map(|(name, _)| ((*name).to_owned(), true))
                    .collect();
                let values = selectors
                    .into_iter()
                    .map(|(name, value)| (name.to_owned(), value))
                    .collect();
                let processed =
                    fid::edit_archive_parameters(processed, &values, &activation, false)?;
                let processed = ParameterRecords::load(processed)?;
                Ok::<_, anyhow::Error>(Processed2d {
                    spectrum,
                    contours,
                    current: None,
                    plane: Some(SelectedPlaneDisplay {
                        selection: DisplayedPlane {
                            root,
                            plane,
                            index,
                            trace,
                            parameters: data.parameters,
                        },
                        current,
                        replaced,
                        processed,
                    }),
                })
            })()
            .map_err(|error| format!("{error:#}"));
            let _ = send.send(result);
        });
        Ok(())
    }

    fn process_3d(
        &mut self,
        order: Option<String>,
        directory: Option<PathBuf>,
    ) -> anyhow::Result<()> {
        use anyhow::{Context, ensure};
        ensure!(!self.processing(), "A VNMR data operation is still running");
        let view = self
            .loaded
            .as_ref()
            .context("Open a 3D VNMR experiment first")?;
        let dataset = view.dataset.clone();
        let mut processing = self.processing_parameters(&dataset.params);
        let acquired = dataset
            .parameter_bytes
            .clone()
            .context("3D processing requires the acquired parameter set")?;
        let (current, _) = self.current_parameter_records()?;
        let mut display_edits = BTreeMap::new();
        if let Some(lb) = self.line_broadening {
            display_edits.insert("lb".to_owned(), Value::Real(lb));
        }
        if let Some(points) = self.fourier_points {
            display_edits.insert("fn".to_owned(), Value::Real((points * 2) as f64));
        }
        if self.inova_template.is_none() {
            let saved_rp = zero_order_phase(dataset.params.number("rp").unwrap_or_default());
            let saved_lp = dataset.params.number("lp").unwrap_or_default() as f32;
            for (name, live, saved) in [
                ("rp", self.phase, saved_rp),
                ("lp", self.first_order_phase, saved_lp),
            ] {
                if live != saved && !self.recipe.contains_key(name) {
                    display_edits.insert(name.to_owned(), Value::Real(f64::from(live)));
                }
            }
        }
        let current =
            fid::edit_archive_parameters(current, &display_edits, &self.recipe_active, false)?;
        let current_parameters = fid::Parameters::load_bytes(&current)?;
        processing.overlay_records(&current_parameters, |name, _| {
            three_d::apodization_parameter(name)
                || three_d::phase_parameter(name)
                || matches!(name, "fiddc3d" | "specdc3d" | "fn" | "fn1" | "fn2")
        });
        for name in ["f1coef", "f2coef"] {
            if let Ok(magic::Value::Text(value)) = self.read_parameter(name, 1) {
                processing.set(name, value);
            }
        }
        let default_root = directory
            .is_none()
            .then(instrument::native_processed_directory)
            .transpose()?;
        let (send, receive) = mpsc::channel();
        self.save_task = Some(receive);
        self.last_error = None;
        self.notice = Some("Processing VNMR 3D Fourier data…".into());
        thread::spawn(move || {
            let result = (|| {
                let volume = three_d::Volume::transform(&dataset, &processing, order.as_deref())?;
                if let Some(directory) = directory {
                    let path = volume.save_desktop(&directory, &acquired, &current)?;
                    Ok(SavedOutput::Volume(path))
                } else {
                    let root = default_root.context("Missing native 3D output directory")?;
                    std::fs::create_dir_all(&root)?;
                    let folder = tempfile::Builder::new().prefix("ft3d-").tempdir_in(root)?;
                    volume.save_desktop(folder.path(), &acquired, &current)?;
                    Ok(SavedOutput::Volume(folder.keep().join("data/data1")))
                }
            })()
            .map_err(|error: anyhow::Error| format!("{error:#}"));
            let _ = send.send(result);
        });
        Ok(())
    }

    fn process_2d(&mut self, options: two_d::Options) -> anyhow::Result<String> {
        use anyhow::Context;
        let view = self.loaded.as_ref().context("Open a 2D experiment first")?;
        let dataset = view.dataset.clone();
        let acquired = dataset
            .parameter_bytes
            .clone()
            .context("2D processing requires saved acquisition parameters")?;
        let recalled = self.inova_template.as_ref();
        let path = self
            .current_procpar()
            .context("Open a VNMR experiment first")?;
        let original = recalled.map_or_else(|| acquired.clone(), |current| current.bytes.clone());
        let notes = recalled.map_or_else(|| view.notes.clone(), |current| current.notes.clone());
        let prior_processed = self.processed_parameter_bytes().unwrap_or(&acquired);
        let prior_processed = if options.skip_parameter_copy {
            prior_processed.to_vec()
        } else {
            // Legacy copypar updates PROCESSED's processing group before
            // restoring CURRENT's acquisition group from it.
            let (live_current, _) = self.current_parameter_records()?;
            fid::overlay_archive_parameters(prior_processed, &live_current, |group| group == 3)?
        };
        let prior_processed_parameters = fid::Parameters::load_bytes(&prior_processed)?;
        let mut parameters = self.processing_parameters(&view.dataset.params);
        if !options.skip_parameter_copy {
            parameters.overlay_groups(&prior_processed_parameters, |group| group == 2);
        }
        if let Some(current) = self.current_parameters() {
            for name in ["ssfilter", "ssfilter1"] {
                let active = self
                    .recipe_active
                    .get(name)
                    .copied()
                    .unwrap_or_else(|| current.is_active(name));
                parameters.set_active(name, active);
            }
        }
        if options.archive_coefficients {
            // The ft1da macro reads CURRENT before ft2d restores acquisition.
            let recipe = self.read_parameter("f1coef", 1);
            let value = match recipe {
                Ok(Value::Text(value)) => value,
                _ => String::new(),
            };
            let active = parameters.is_active("f1coef");
            parameters.set("f1coef", value);
            parameters.set_active("f1coef", active);
        }
        let is_processing = |name: &str| {
            self.current_parameters()
                .and_then(|current| current.group(name))
                .or_else(|| view.dataset.params.group(name))
                .is_none_or(|group| group == 3)
        };
        let mut edits = self
            .recipe
            .iter()
            .filter(|(name, _)| is_processing(name))
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect::<BTreeMap<_, _>>();
        let processing_activation = self
            .recipe_active
            .iter()
            .filter(|(name, _)| is_processing(name))
            .map(|(name, active)| (name.clone(), *active))
            .collect::<BTreeMap<_, _>>();
        if let Some(lb) = self.line_broadening {
            parameters.set("lb", lb.to_string());
            edits.insert("lb".into(), Value::Real(lb));
        }
        if let Some(fn0) = self.fourier_points {
            parameters.set("fn", (fn0 * 2).to_string());
        }
        for name in ["lb", "fn"] {
            if let Some(active) = self.recipe_active.get(name) {
                parameters.set_active(name, *active);
            }
        }
        if recalled.is_none() {
            for (name, value) in [("rp", self.phase), ("lp", self.first_order_phase)] {
                parameters.set(name, value.to_string());
                edits.insert(name.into(), Value::Real(f64::from(value)));
            }
        }
        let display_edits = self.recipe.clone();
        let display_activation = self.recipe_active.clone();
        let (send, receive) = mpsc::channel();
        self.two_d_task = Some(receive);
        thread::spawn(move || {
            let result = (|| {
                let restore_acquisition = !options.skip_parameter_copy;
                let bytes = if restore_acquisition {
                    fid::overlay_archive_parameters(&original, &prior_processed, |group| {
                        group == 2
                    })?
                } else {
                    original.to_vec()
                };
                let display = two_d_display_parameters(
                    fid::Parameters::load_bytes(&bytes)?,
                    &display_edits,
                    &display_activation,
                    restore_acquisition.then_some(&prior_processed_parameters),
                );
                let spectrum = two_d::transform_with_display(
                    &dataset,
                    &parameters,
                    &prior_processed_parameters,
                    &display,
                    &options,
                )?;
                let mut activation = processing_activation;
                for name in edits.keys() {
                    activation
                        .entry(name.clone())
                        .or_insert_with(|| parameters.is_active(name));
                }
                for (name, value) in [
                    ("fn", spectrum.f2.count * 2),
                    ("fn1", spectrum.f1.count * 2),
                    ("lvl", 0),
                    ("tlt", 0),
                ] {
                    edits.insert(name.into(), Value::Real(value as f64));
                    activation.insert(name.into(), parameters.is_active(name));
                }
                let bytes = fid::edit_archive_parameters(bytes, &edits, &activation, false)?;
                let current_parameters = RecalledParameters::from_bytes(path, bytes, notes)?;
                let processed =
                    two_d_processed_parameters(prior_processed, &current_parameters, &options)?;
                let current = CurrentAfter2d {
                    source: dataset,
                    parameters: current_parameters,
                    processed,
                    restore_acquisition,
                };
                Ok::<_, anyhow::Error>(Processed2d {
                    contours: contour::Contours::from_spectrum(&spectrum),
                    spectrum,
                    current: Some(current),
                    plane: None,
                })
            })()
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
            let _ = send.send(Ok(Processed2d {
                spectrum,
                contours,
                current: None,
                plane: None,
            }));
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
            _ => self
                .inova_template
                .as_ref()
                .and_then(|current| current.parameters.number(name))
                .or_else(|| trace.dataset.params.number(name))
                .unwrap_or_default(),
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
                    let archive = self
                        .loaded
                        .as_ref()
                        .and_then(|data| data.dataset.directory.parent());
                    appdirs::AppDirs::for_workspace(
                        &self.profile.runtime,
                        self.user_directory.as_deref(),
                        archive,
                    )
                    .map(|libraries| {
                        self.macro_task = Some(macro_task::ScriptTask::start(
                            line,
                            libraries,
                            self.ui_context.clone(),
                        ));
                        String::new()
                    })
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
            Command::Retrieve {
                path,
                kind,
                show_parameters,
            } => {
                if kind == archive::Kind::Fid {
                    ensure!(
                        self.inova_job.is_none() && self.acquisition_task.is_none(),
                        "Cannot retrieve a FID while acquisition is active"
                    );
                }
                let path = archive::locate(self.current_procpar().as_deref(), &path, kind)?
                    .with_context(|| format!("VNMR archive {} does not exist", path.display()))?;
                ensure!(
                    !archive::requires_record_restore(&path)?,
                    "VFS and regulated record retrieval require the original restore path"
                );
                let directory = path.is_dir();
                let parameter_only = kind == archive::Kind::Parameters
                    || path.file_name().is_some_and(|name| name == "procpar")
                    || path.extension().is_some_and(|ext| ext == "par")
                    || (directory && !path.join("fid").try_exists()?);
                if parameter_only {
                    self.recall_parameters(
                        if directory {
                            path.join("procpar")
                        } else {
                            path
                        },
                        show_parameters,
                    )
                } else {
                    if directory {
                        for name in ["fid", "procpar"] {
                            let file = path.join(name);
                            ensure!(
                                !file.try_exists()? || !archive::requires_record_restore(&file)?,
                                "VFS and regulated record retrieval require the original restore path"
                            );
                        }
                    }
                    self.load_view(path, 0, None, None, true, true);
                    Ok("Opening experiment…".into())
                }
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
                let loaded = self.loaded.as_ref().context("Open a 2D experiment first")?;
                let mut params = self.processing_parameters(&loaded.dataset.params);
                if self.inova_template.is_none() {
                    params.set("rp", self.phase.to_string());
                    params.set("lp", self.first_order_phase.to_string());
                }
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
                if let Some(selected) = &self.displayed_plane
                    && let Ok(trace) = self.read_parameter("trace", 1)
                    && trace.text()? != selected.trace
                {
                    self.show_3d_plane(
                        selected.plane,
                        selected.index,
                        true,
                        Some(selected.root.clone()),
                    )?;
                    return Ok(String::new());
                }
                let plane = self.displayed_plane.as_ref().map(|plane| &plane.parameters);
                let acquired = plane
                    .or_else(|| self.processed_parameters())
                    .context("Open a 2D experiment first")?
                    .clone();
                let display = two_d_display_parameters(
                    self.current_parameters()
                        .or(plane)
                        .context("Open a 2D experiment first")?
                        .clone(),
                    &self.recipe,
                    &self.recipe_active,
                    None,
                );
                if let (Some(spectrum), Some(contours)) =
                    (&mut self.two_d_spectrum, &mut self.contours)
                    && spectrum.display_axes(&acquired, &display)?
                {
                    contours.display_axes(spectrum);
                    self.contour_id = self.contour_id.wrapping_add(1);
                }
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
                let mut params = self.processing_parameters(&loaded.dataset.params);
                let points = self
                    .fourier_points
                    .or_else(|| fourier_size(&params))
                    .filter(|size| *size > 0);
                if let Some(lb) = self.line_broadening {
                    params.set("lb", lb.to_string());
                }
                let updated_current = if let Some(current) = &self.inova_template {
                    let acquired = loaded.dataset.parameter_bytes.as_deref().context(
                        "Processing after parameter recall needs the acquired VNMR parameters",
                    )?;
                    let bytes =
                        fid::overlay_archive_parameters(&current.bytes, acquired, |group| {
                            group == 2
                        })?;
                    Some(RecalledParameters::from_bytes(
                        current.path.clone(),
                        bytes,
                        current.notes.clone(),
                    )?)
                } else {
                    None
                };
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
                    false,
                );
                self.current_after_fourier = updated_current;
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
                if parameter == "lp" {
                    ensure!((value as f32).is_finite(), "lp is too large");
                }
                if matches!(parameter.as_str(), "lb" | "fn") {
                    self.recipe_active.insert(parameter.clone(), true);
                }
                let value = if parameter == "rp" && !(value as f32).is_finite() {
                    f64::from(zero_order_phase(value))
                } else {
                    value
                };
                if self.loaded.is_none()
                    || self.inova_template.is_some()
                    || matches!(parameter.as_str(), "rp" | "lp")
                {
                    self.recipe.insert(parameter.clone(), Value::Real(value));
                    if self.loaded.is_none() {
                        return Ok(format!("{parameter} = {value}"));
                    }
                }
                match parameter.as_str() {
                    "rp" => {
                        self.phase = zero_order_phase(value);
                        self.component = Component::Real;
                    }
                    "lp" => {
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
                    if self.draft.console != ConsoleFamily::Offline {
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
                if ui.add_enabled(self.setup_report_task.is_none(), egui::Button::new("Check workstation"))
                    .on_hover_text("Check the fields shown and save a local setup log")
                    .clicked()
                {
                    self.check_draft_setup();
                }
                if self.setup_report_task.is_some() { ui.spinner(); }
            });
        });
        ui.add_space(12.0);
        section().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.strong(&self.report.summary);
                if self.report_task.is_some() { ui.spinner(); }
                if ui.button("Copy Diagnostics").clicked() {
                    let mut diagnostics = format!("{}\n{}", self.report.summary, self.report.details);
                    if let Some(setup) = &self.setup_report {
                        diagnostics.push_str(&format!("\n\n{}\n{}", setup.summary, setup.details));
                    }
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
            if let Some(setup) = &self.setup_report {
                ui.separator();
                ui.strong(&setup.summary);
                ui.label(&setup.details);
            }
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

fn zero_order_phase(angle: f64) -> f32 {
    ((angle.rem_euclid(360.0) + 180.0).rem_euclid(360.0) - 180.0) as f32
}

fn two_d_processed_parameters(
    original: Vec<u8>,
    current: &RecalledParameters,
    options: &two_d::Options,
) -> anyhow::Result<ParameterRecords> {
    let original = if options.skip_parameter_copy {
        original
    } else {
        fid::overlay_archive_parameters(&original, &current.bytes, |group| group == 3)?
    };
    let processed = fid::Parameters::load_bytes(&original)?;
    let mut edits = BTreeMap::new();
    let mut activation = BTreeMap::new();
    if !options.skip_parameter_copy && processed.is_string("ptspec3d") {
        edits.insert("ptspec3d".into(), Value::Text("nnn".into()));
        activation.insert("ptspec3d".into(), processed.is_active("ptspec3d"));
    }
    if !options.weighted {
        for name in [
            "lb", "sb", "gf", "sa", "awc", "sbs", "gfs", "sas", "lb1", "sb1", "gf1", "awc1",
            "sbs1", "gfs1",
        ] {
            activation.insert(name.to_owned(), false);
        }
    }
    for dimension in ["fn", "fn1"] {
        if !current.parameters.is_active(dimension)
            && processed.values(dimension).is_some()
            && let Some(value) = current.parameters.number(dimension)
        {
            edits.insert(dimension.to_owned(), Value::Real(value));
            activation.insert(dimension.to_owned(), processed.is_active(dimension));
        }
    }
    let edited = fid::edit_archive_parameters(original, &edits, &activation, false)?;
    ParameterRecords::load(edited)
}

fn two_d_display_parameters(
    mut current: fid::Parameters,
    edits: &BTreeMap<String, Value>,
    activation: &BTreeMap<String, bool>,
    restored: Option<&fid::Parameters>,
) -> fid::Parameters {
    for name in [
        "axis", "rfl", "rfp", "rfl1", "rfp1", "rfl2", "rfp2", "scalesw", "scalesw1", "scalesw2",
        "downsamp",
    ] {
        if restored.is_some_and(|acquired| acquired.group(name) == Some(2)) {
            continue;
        }
        if let Some(value) = edits.get(name) {
            current.set(name, value.display());
        }
        if let Some(active) = activation.get(name) {
            current.set_active(name, *active);
        }
    }
    current
}

fn experiment_notes(directory: &Path) -> String {
    let mut notes = Vec::new();
    if let Ok(file) = std::fs::File::open(directory.join("text")).or_else(|error| {
        if directory.ends_with("acqfil")
            && let Some(parent) = directory.parent()
        {
            std::fs::File::open(parent.join("text"))
        } else {
            Err(error)
        }
    }) {
        let _ = file.take(64 * 1024).read_to_end(&mut notes);
    }
    String::from_utf8_lossy(&notes).trim().to_owned()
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

fn fourier_size(parameters: &fid::Parameters) -> Option<usize> {
    let value = parameters.number("fn")?;
    ((2.0..=1_048_576.0).contains(&value)
        && value.fract() == 0.0
        && (value as usize).is_power_of_two())
    .then_some(value as usize / 2)
}

fn example_path() -> Option<PathBuf> {
    let path = desktop_assets().join("fidlib/fid1d.fid");
    path.is_dir().then_some(path)
}

fn desktop_assets() -> PathBuf {
    if let Ok(executable) = std::env::current_exe()
        && let Some(bin) = executable.parent()
        && let Some(assets) = [
            bin.join("vnmr-resources"),
            bin.join("../Resources/vnmr-resources"),
        ]
        .into_iter()
        .find(|directory| directory.is_dir())
    {
        return assets;
    }
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/common")
}

#[cfg(test)]
mod retrieval_tests {
    use super::*;

    fn settle(app: &mut App, ctx: &egui::Context) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while app.processing() || app.macro_task.is_some() {
            assert!(
                std::time::Instant::now() < deadline,
                "VNMR command did not finish"
            );
            app.poll(ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn workstation_setup_result_isolated_from_saved_console_status() {
        let ctx = egui::Context::default();
        let mut app = App::with_profile(Profile::default(), ctx.clone());
        app.report = Report {
            summary: "Saved console status".into(),
            details: String::new(),
            ready: true,
        };
        let (send, receive) = mpsc::channel();
        send.send(Report {
            summary: "Draft setup".into(),
            details: "Setup log local-file".into(),
            ready: false,
        })
        .unwrap();
        app.setup_report_task = Some(receive);
        app.poll(&ctx);
        assert!(app.report.ready);
        assert_eq!(app.report.summary, "Saved console status");
        assert_eq!(app.setup_report.as_ref().unwrap().summary, "Draft setup");
        let (send, receive) = mpsc::channel();
        send.send(Report {
            summary: "Updated saved console".into(),
            details: String::new(),
            ready: true,
        })
        .unwrap();
        app.report_task = Some(receive);
        app.poll(&ctx);
        assert_eq!(app.report.summary, "Updated saved console");
        assert_eq!(
            app.setup_report.as_ref().unwrap().details,
            "Setup log local-file"
        );
    }

    #[test]
    fn dconi_changes_saved_axis_units_without_transforming_quadratures_again() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/quadrupolar");
        let archive = fixture.join("mqmas-shear.fid");
        let expected = std::fs::read(fixture.join("mqmas-shear.dat")).unwrap();
        let root = tempfile::tempdir().unwrap();
        let template = root.path().join("display.par");
        std::fs::create_dir(&template).unwrap();
        std::fs::write(
            template.join("procpar"),
            b"axis 2 2 8 0 0 4 1 0 1 64\n1 \"hh\"\n0\n",
        )
        .unwrap();
        let ctx = egui::Context::default();
        let mut app = App::with_profile(Profile::default(), ctx.clone());
        app.run_command(&format!("rt('{}')", archive.display()), false);
        settle(&mut app, &ctx);
        app.run_command(&format!("rtp('{}','nomenu')", template.display()), false);
        settle(&mut app, &ctx);
        app.run_command("wft2d('ptype','not2dc','nopars',1,0,0,0,0,0,1,0)", false);
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        let id = app.contour_id;
        let snapshot = app.inova_template.as_ref().unwrap().bytes.clone();
        assert_eq!(app.two_d_spectrum.as_ref().unwrap().f2.at(0.0), 16000.0);
        assert_eq!(app.two_d_spectrum.as_ref().unwrap().f1.at(0.0), 8000.0);
        app.run_command("dconi", false);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        assert_eq!(app.contour_id, id);

        app.run_command("axis='hk'\nscalesw=2\nscalesw1=0.5\ndownsamp=4\nrfl=300\nrfp=20\nrfl1=200\nrfp1=50\ndconi", false);
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        assert_ne!(app.contour_id, id);
        assert_eq!(app.inova_template.as_ref().unwrap().bytes, snapshot);
        let spectrum = app.two_d_spectrum.as_ref().unwrap();
        assert_eq!(spectrum.f2.unit(), "Hz");
        assert_eq!(spectrum.f1.unit(), "kHz");
        assert_eq!(spectrum.f2.at(0.0), 7860.0);
        assert!((spectrum.f1.at(0.0) - 3.925).abs() < 1e-12);
        two_d::verify_reference_grid(spectrum, &expected, "dconi after axis edits", 1e-5);

        app.run_command("off('scalesw1')\ndconi", false);
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        assert!((app.two_d_spectrum.as_ref().unwrap().f1.at(0.0) - 7.85).abs() < 1e-12);
        app.run_command("scalesw1=0.5\ndconi", false);
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        assert!((app.two_d_spectrum.as_ref().unwrap().f1.at(0.0) - 3.925).abs() < 1e-12);

        let old_view = app.contour_id;
        app.run_command("rfl1=1e308\nrfp1=-1e308\ndconi", false);
        settle(&mut app, &ctx);
        assert!(
            app.last_error
                .as_deref()
                .unwrap_or_default()
                .contains("Invalid 2D frequency reference")
        );
        assert_eq!(app.contour_id, old_view);
        assert!((app.two_d_spectrum.as_ref().unwrap().f1.at(0.0) - 3.925).abs() < 1e-12);
    }

    #[test]
    fn two_d_recall_restores_acquisition_and_commits_only_after_transform() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/quadrupolar");
        let acquired = fixture.join("mqmas-shear.fid");
        let reference = std::fs::read(fixture.join("mqmas-shear.dat")).unwrap();
        let root = tempfile::tempdir().unwrap();
        let template = root.path().join("processing.par");
        std::fs::create_dir(&template).unwrap();
        let saved = std::fs::read(acquired.join("procpar")).unwrap();
        let changes = BTreeMap::from(
            [
                ("fn", 256.0),
                ("ni", 3.0),
                ("nt", 4.0),
                ("sw", 9999.0),
                ("lvl", 3.0),
                ("tlt", 6.0),
                ("rp1", 15.0),
            ]
            .map(|(name, value)| (name.to_owned(), Value::Real(value))),
        );
        let activation = BTreeMap::from([("fn".to_owned(), false)]);
        let current = fid::edit_archive_parameters(saved, &changes, &activation, false).unwrap();
        std::fs::write(template.join("procpar"), current).unwrap();

        let ctx = egui::Context::default();
        let mut app = App::with_profile(Profile::default(), ctx.clone());
        app.run_command(&format!("rt('{}')", acquired.display()), false);
        settle(&mut app, &ctx);
        let raw = app.loaded.as_ref().unwrap().fid.points.clone();
        app.run_command(&format!("rtp('{}','nomenu')", template.display()), false);
        settle(&mut app, &ctx);
        assert_eq!(app.read_parameter("ni", 1).unwrap(), Value::Real(3.0));

        app.run_command("fn=128\noff('fn')", false);
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        for (command, ni, nt, sw) in [
            (
                "wft2d('ptype','not2dc','nopars',1,0,0,0,0,0,1,0)",
                3.0,
                4.0,
                9999.0,
            ),
            ("wft2d('ptype','not2dc',1,0,0,0,0,0,1,0)", 8.0, 1.0, 16000.0),
        ] {
            app.run_command(command, false);
            settle(&mut app, &ctx);
            assert!(app.last_error.is_none(), "{:?}", app.last_error);
            for (name, expected) in [
                ("ni", ni),
                ("nt", nt),
                ("sw", sw),
                ("fn", 64.0),
                ("fn1", 64.0),
                ("lvl", 0.0),
                ("tlt", 0.0),
                ("rp1", 15.0),
            ] {
                assert_eq!(
                    app.read_parameter(name, 1).unwrap(),
                    Value::Real(expected),
                    "{command}: {name}"
                );
            }
            assert!(!app.current_parameters().unwrap().is_active("fn"));
            assert_eq!(app.loaded.as_ref().unwrap().fid.points, raw);
            two_d::verify_reference_grid(
                app.two_d_spectrum.as_ref().unwrap(),
                &reference,
                command,
                1e-5,
            );
        }

        let destination = root.path().join("synchronized.par");
        app.run_command(&format!("svp('{}')", destination.display()), false);
        settle(&mut app, &ctx);
        let persisted = fid::Parameters::open(&destination.join("procpar")).unwrap();
        assert_eq!(persisted.number("ni"), Some(8.0));
        assert_eq!(persisted.number("rp1"), Some(15.0));
        assert_eq!(persisted.number("fn"), Some(64.0));
        assert!(!persisted.is_active("fn"));

        let archive = root.path().join("synchronized.fid");
        app.run_command(&format!("svf('{}')", archive.display()), false);
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        let output = fid::Dataset::open(&archive).unwrap();
        assert_eq!(output.params.number("sw"), Some(16000.0));
        assert_eq!(output.params.number("rp1"), Some(15.0));
        assert_eq!(
            std::fs::read(archive.join("fid")).unwrap(),
            std::fs::read(acquired.join("fid")).unwrap()
        );

        let committed = app.inova_template.as_ref().unwrap().bytes.clone();
        let displayed = app.contour_id;
        app.run_command("fn1=2\nwft2d('ptype','not2dc',1,0,0,0,0,0,1,0)", false);
        settle(&mut app, &ctx);
        assert!(
            app.last_error
                .as_deref()
                .unwrap_or_default()
                .contains("fn1 must be a power-of-two")
        );
        assert_eq!(app.inova_template.as_ref().unwrap().bytes, committed);
        assert_eq!(app.read_parameter("fn1", 1).unwrap(), Value::Real(2.0));
        assert_eq!(app.contour_id, displayed);
        assert_eq!(app.loaded.as_ref().unwrap().fid.points, raw);
    }

    #[test]
    fn ft3d_command_writes_reduced_vnmr_data_on_the_worker_thread() {
        let root = tempfile::tempdir().unwrap();
        let library = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/three-d");
        let source = library.join("dense.fid");
        let fid_before = std::fs::read(source.join("fid")).unwrap();
        let params_before = std::fs::read(source.join("procpar")).unwrap();
        let output = root.path().join("datadir3d");
        let ctx = egui::Context::default();
        let mut app = App::with_profile(Profile::default(), ctx.clone());
        app.run_command(&format!("rt('{}')", source.display()), false);
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        let command = format!(
            "ft3d('fg','{}') echo('dense processing finished')",
            output.display()
        );
        app.run_command(&command, false);
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        assert!(app.transcript.contains("dense processing finished"));
        let expected = std::fs::read(library.join("dense-states-reduced.data")).unwrap();
        let written = std::fs::read(output.join("data/data1")).unwrap();
        assert_eq!(written.len(), expected.len());
        assert_eq!(written[..68], expected[..68]);
        assert_eq!(std::fs::read(source.join("fid")).unwrap(), fid_before);
        assert_eq!(
            std::fs::read(source.join("procpar")).unwrap(),
            params_before
        );

        app.run_command(&command, false);
        settle(&mut app, &ctx);
        assert!(app.last_error.is_some());
        assert_eq!(std::fs::read(output.join("data/data1")).unwrap(), written);
    }

    #[test]
    fn getplane_follows_native_ft3d_and_saves_the_processed_parameters() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/three-d");
        let archive = fixtures.join("dense.fid");
        let output = tempfile::tempdir().unwrap();
        let path = output.path().join("datadir3d");
        let ctx = egui::Context::default();
        let mut app = App::with_profile(Profile::default(), ctx.clone());
        app.run_command(&format!("rt('{}')", archive.display()), false);
        settle(&mut app, &ctx);
        app.run_command(
            &format!(
                "ft3d('fg','{}') getplane('xall') echo(plane,path3d)",
                path.display()
            ),
            false,
        );
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        assert!(app.transcript.contains(&format!("f1f3 {}", path.display())));
        let directory = path.join("extr");
        let parameters = fid::Parameters::open(&directory.join("procpar3d")).unwrap();
        assert_eq!(parameters.number("fn1"), Some(32.0));
        assert_eq!(parameters.number("fn2"), Some(64.0));
        assert_eq!(parameters.number("fn"), Some(64.0));
        assert_eq!(parameters.number("ni"), Some(8.0));
        for name in ["dataf1f2.1", "dataf1f3.1", "dataf2f3.proj"] {
            let written = std::fs::read(directory.join(name)).unwrap();
            let original = std::fs::read(fixtures.join("original-planes").join(name)).unwrap();
            assert_eq!(written.len(), original.len());
            assert_eq!(written[..60], original[..60], "{name}");
        }

        let first = output.path().join("second-volume");
        let separate = output.path().join("separate-output");
        app.run_command(
            &format!(
                "ft3d('fg','{}') getplane('f1f2','{}','{}') getplane('f2f3')",
                first.display(),
                first.display(),
                separate.display()
            ),
            false,
        );
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        assert!(separate.join("extr/dataf1f2.1").is_file());
        assert!(first.join("extr/dataf2f3.1").is_file());

        let other = fixtures.parent().unwrap().join("four-trace/raw-stock.fid");
        app.run_command(
            &format!("rt('{}') getplane('f1f3')", other.display()),
            false,
        );
        settle(&mut app, &ctx);
        assert!(app.volume_source.is_none());
        assert!(
            app.last_error
                .as_ref()
                .unwrap()
                .contains("Supply the processed 3D data directory")
        );
        assert!(!first.join("extr/dataf1f3.1").exists());
    }

    #[test]
    fn desktop_ft3d_applies_apodization_from_a_saved_experiment() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/three-d");
        let workspace = tempfile::tempdir().unwrap();
        let archive = workspace.path().join("apodized.fid");
        let destination = workspace.path().join("processed");
        std::fs::create_dir(&archive).unwrap();
        std::fs::copy(fixtures.join("dense.fid/fid"), archive.join("fid")).unwrap();
        std::fs::copy(
            fixtures.join("apodized-states.procpar"),
            archive.join("procpar"),
        )
        .unwrap();
        let ctx = egui::Context::default();
        let mut app = App::with_profile(Profile::default(), ctx.clone());
        app.run_command(
            &format!(
                "rt('{}') ft3d('fg','{}') getplane('xall') dplane('f1f3',1)",
                archive.display(),
                destination.display()
            ),
            false,
        );
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        assert!(app.contour_visible);
        let parameters = fid::Parameters::open(&destination.join("extr/procpar3d")).unwrap();
        for (name, value) in [("lb", 120.0), ("sb1", -0.0014), ("gf2", 0.0012)] {
            assert_eq!(parameters.number(name), Some(value), "{name}");
            assert!(parameters.is_active(name), "{name}");
        }

        let replacement = workspace.path().join("weights.par");
        std::fs::create_dir(&replacement).unwrap();
        let saved = std::fs::read(archive.join("procpar")).unwrap();
        let current = fid::edit_archive_parameters(
            saved,
            &BTreeMap::from([("gf2".to_owned(), Value::Real(0.003))]),
            &BTreeMap::new(),
            false,
        )
        .unwrap();
        std::fs::write(replacement.join("procpar"), current).unwrap();
        let updated = workspace.path().join("updated");
        app.run_command(
            &format!(
                "rtp('{}') lb=240 ft3d('fg','{}')",
                replacement.display(),
                updated.display()
            ),
            false,
        );
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        let new_sidecar = fid::Parameters::open(&updated.join("data/info/procpar3d")).unwrap();
        assert_eq!(new_sidecar.number("lb"), Some(240.0));
        assert_eq!(new_sidecar.number("gf2"), Some(0.003));
        assert_ne!(
            std::fs::read(destination.join("data/data1")).unwrap(),
            std::fs::read(updated.join("data/data1")).unwrap()
        );

        let disabled = |app: &mut App, lb: u32| {
            let output = workspace.path().join(format!("disabled-{lb}"));
            app.run_command(
                &format!(
                    "rt('{}') lb={lb} off('lb') ft3d('fg','{}')",
                    archive.display(),
                    output.display()
                ),
                false,
            );
            settle(app, &ctx);
            assert!(app.last_error.is_none(), "{:?}", app.last_error);
            let sidecar = fid::Parameters::open(&output.join("data/info/procpar3d")).unwrap();
            assert_eq!(sidecar.number("lb"), Some(f64::from(lb)));
            assert!(!sidecar.is_active("lb"));
            std::fs::read(output.join("data/data1")).unwrap()
        };
        let inactive_data = disabled(&mut app, 240);
        assert_eq!(inactive_data, disabled(&mut app, 480));

        let reenabled = workspace.path().join("reenabled");
        app.run_command(
            &format!(
                "rt('{}') off('lb') lb=240 ft3d('fg','{}')",
                archive.display(),
                reenabled.display()
            ),
            false,
        );
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        let sidecar = fid::Parameters::open(&reenabled.join("data/info/procpar3d")).unwrap();
        assert_eq!(sidecar.number("lb"), Some(240.0));
        assert!(sidecar.is_active("lb"));
        assert_ne!(
            std::fs::read(reenabled.join("data/data1")).unwrap(),
            inactive_data
        );
    }

    #[test]
    fn desktop_ft3d_uses_saved_phases_and_live_phase_edits() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/three-d");
        let workspace = tempfile::tempdir().unwrap();
        let archive = workspace.path().join("phased.fid");
        let saved = workspace.path().join("saved");
        let updated = workspace.path().join("updated");
        std::fs::create_dir(&archive).unwrap();
        std::fs::copy(fixtures.join("dense.fid/fid"), archive.join("fid")).unwrap();
        std::fs::copy(
            fixtures.join("phased-states.procpar"),
            archive.join("procpar"),
        )
        .unwrap();
        let ctx = egui::Context::default();
        let mut app = App::with_profile(Profile::default(), ctx.clone());
        app.run_command(
            &format!(
                "rt('{}') ft3d('fg','{}') rp=270 lp=17 rp2=20 lp2=-15 ft3d('fg','{}') \
             getplane('xall') dplane('f1f3',1)",
                archive.display(),
                saved.display(),
                updated.display(),
            ),
            false,
        );
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        assert!(app.contour_visible);
        let original = std::fs::read(fixtures.join("phased-states-f1.data")).unwrap();
        let output = std::fs::read(saved.join("data/data1")).unwrap();
        assert_eq!(output[44..68], original[44..68]);
        let changed = std::fs::read(updated.join("data/data1")).unwrap();
        let phases = changed[44..68]
            .as_chunks::<4>()
            .0
            .iter()
            .copied()
            .map(f32::from_le_bytes)
            .collect::<Vec<_>>();
        assert_eq!(phases, [270.0, 17.0, -41.0, 17.0, 20.0, -15.0]);
        assert_ne!(changed[264..], output[264..]);
        let sidecar = fid::Parameters::open(&updated.join("extr/procpar3d")).unwrap();
        assert_eq!(sidecar.number("rp"), Some(270.0));
        assert_eq!(sidecar.number("lp2"), Some(-15.0));
    }

    #[test]
    fn desktop_ft3d_uses_live_dc_flags_and_fourier_size() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/three-d");
        let workspace = tempfile::tempdir().unwrap();
        let destination = workspace.path().join("dc-corrected");
        let ctx = egui::Context::default();
        let mut app = App::with_profile(Profile::default(), ctx.clone());
        app.run_command(
            &format!(
                "rt('{}') fiddc3d='YnN' specdc3d='Yny' fn=128 fn1=64 fn2=64 ft3d('fg','{}') getplane('xall') dplane('f1f3',1)",
                fixtures.join("dc.fid").display(), destination.display(),
            ),
            false,
        );
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        let params = fid::Parameters::open(&destination.join("extr/procpar3d")).unwrap();
        assert_eq!(params.text("fiddc3d"), Some("YnN"));
        assert_eq!(params.text("specdc3d"), Some("Yny"));
        for (name, points) in [("fn", 128.0), ("fn1", 64.0), ("fn2", 64.0)] {
            assert_eq!(params.number(name), Some(points));
            assert!(params.is_active(name));
        }
        assert!(app.contour_visible);
        let plot = app.two_d_spectrum.as_ref().unwrap();
        assert_eq!(plot.axis_names(), ["F1", "F3"]);
        assert_eq!([plot.f2.count, plot.f1.count], [32, 64]);
    }

    #[test]
    fn saved_3d_planes_open_through_the_vnmr_display_commands() {
        let reference =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/three-d/original-planes");
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path().join("datadir3d");
        let path = root.join("extr");
        std::fs::create_dir_all(&path).unwrap();
        for entry in std::fs::read_dir(&reference).unwrap() {
            let entry = entry.unwrap();
            std::fs::copy(entry.path(), path.join(entry.file_name())).unwrap();
        }
        let ctx = egui::Context::default();
        let mut app = App::with_profile(Profile::default(), ctx.clone());
        let sidecar = path.join("procpar3d");
        let mut contents = std::fs::read(&sidecar).unwrap();
        contents.extend_from_slice(
            b"
dfrq2 5 1 1000000000 -1000000000 0 2 1 0 1 64
1 50
0
",
        );
        std::fs::write(&sidecar, &contents).unwrap();
        let run = |app: &mut App, input: &str| {
            app.run_command(input, false);
            settle(app, &ctx);
            assert!(app.last_error.is_none(), "{:?}", app.last_error);
            assert!(app.contour_visible);
        };
        run(
            &mut app,
            &format!("path3d='{}' dplane('f1f2',9) dconi", root.display()),
        );
        let spectrum = app.two_d_spectrum.as_ref().unwrap();
        let point = std::fs::read(reference.join("dataf1f2.9")).unwrap();
        let offset = 60 + (2 * 32 + 3) * 4;
        let expected = f32::from_be_bytes(point[offset..offset + 4].try_into().unwrap());
        assert_eq!(spectrum.absorbed(3, 2), expected);
        assert_eq!((spectrum.f2.count, spectrum.f1.count), (32, 16));
        assert_eq!(spectrum.axis_names(), ["F2", "F1"]);
        assert_eq!(spectrum.f2.at(0.0), 120.0);
        assert_eq!(app.read_parameter("sw2", 1).unwrap(), Value::Real(6000.0));
        assert_eq!(
            app.processed_parameters().unwrap().number("sw2"),
            Some(6000.0)
        );
        run(&mut app, "axis='hh1' rfl2=100 dconi");
        let axis = &app.two_d_spectrum.as_ref().unwrap().f2;
        assert_eq!(axis.unit(), "ppm");
        assert!((axis.at(0.0) - 5900.0 / 150.674426888).abs() < 1e-10);
        run(
            &mut app,
            "nextpl getvalue('planeno','processed'):$n echo('selected',$n)",
        );
        assert!(
            (app.two_d_spectrum.as_ref().unwrap().f2.at(0.0) - 5900.0 / 150.674426888).abs()
                < 1e-10
        );
        run(&mut app, "axis='hh2' dconi");
        assert_eq!(app.two_d_spectrum.as_ref().unwrap().f2.at(0.0), 118.0);
        assert!(app.transcript.contains("selected 10"));
        run(&mut app, "prevpl");
        assert_eq!(app.displayed_plane.as_ref().unwrap().index, 9);
        run(&mut app, "trace='f1' dconi");
        let spectrum = app.two_d_spectrum.as_ref().unwrap();
        assert_eq!(spectrum.axis_names(), ["F1", "F2"]);
        assert_eq!(spectrum.absorbed(2, 3), expected);
        run(&mut app, "select('f1f2','pl9','oldpar')");
        assert_eq!(app.displayed_plane.as_ref().unwrap().index, 9);
        run(&mut app, "select('f2f3','proj',9)");
        assert_eq!(app.displayed_plane.as_ref().unwrap().index, 0);
        app.run_command("dproj('f2f3',9)", false);
        settle(&mut app, &ctx);
        assert!(
            app.last_error
                .as_ref()
                .unwrap()
                .contains("projection display options")
        );
        assert_eq!(app.displayed_plane.as_ref().unwrap().index, 0);
        run(&mut app, "dproj('f2f3')");
        assert_eq!(app.displayed_plane.as_ref().unwrap().index, 0);
        assert_eq!(app.displayed_plane.as_ref().unwrap().plane.name(), "f2f3");
        app.run_command("dplane('f2f3',99)", false);
        settle(&mut app, &ctx);
        assert!(
            app.last_error
                .as_ref()
                .unwrap()
                .contains("exceeds the saved maximum")
        );
        assert_eq!(app.displayed_plane.as_ref().unwrap().index, 0);
    }

    #[test]
    fn two_d_processed_parameters_preserve_display_records_and_nopars_semantics() {
        let archive = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/quadrupolar/mqmas-shear.fid");
        let path = archive.join("procpar");
        let original = std::fs::read(&path).unwrap();
        let root = tempfile::tempdir().unwrap();
        let template = root.path().join("current.par");
        std::fs::create_dir(&template).unwrap();
        std::fs::write(
            template.join("procpar"),
            b"rp1 1 1 360 -360 0 4 1 0 1 64\n1 15\n0\nlb 1 1 100 0 0 3 1 0 1 64\n1 3\n0\nfn 7 1 524288 64 -2 3 1 1 1 64\n1 128\n0\naxis 2 2 8 0 0 4 1 0 1 64\n1 \"hh\"\n0\n",
        )
        .unwrap();
        let ctx = egui::Context::default();
        let mut app = App::with_profile(Profile::default(), ctx.clone());
        let run = |command: &str, app: &mut App| {
            app.run_command(command, false);
            settle(app, &ctx);
            assert!(
                app.last_error.is_none(),
                "{:?} from {command}",
                app.last_error
            );
        };
        run(&format!("rt('{}')", archive.display()), &mut app);
        let saved_rp1 = app.processed_parameters().unwrap().number("rp1").unwrap();
        let saved_fn = app.processed_parameters().unwrap().number("fn").unwrap();
        run(&format!("RTP('{}','nomenu')", template.display()), &mut app);
        run("ft2d('ptype','not2dc',1,0,0,0,0,0,1,0)", &mut app);
        assert_eq!(app.read_parameter("rp1", 1).unwrap(), Value::Real(15.0));
        let processed = app.processed_parameters().unwrap();
        assert_eq!(processed.number("rp1"), Some(saved_rp1));
        assert_eq!(processed.number("lb"), Some(3.0));
        assert!(!processed.is_active("lb"));
        run(
            "on('lb','current'):$ac\non('lb','processed'):$ap\necho('active',$ac,$ap)",
            &mut app,
        );
        assert!(app.transcript.lines().any(|line| line == "active 1 0"));

        run(
            "fn=64\non('fn')\nwft2d('ptype','not2dc','nopars',1,0,0,0,0,0,1,0)",
            &mut app,
        );
        let processed = app.processed_parameters().unwrap();
        assert_eq!(processed.number("fn"), Some(saved_fn));
        assert!(!processed.is_active("lb"));
        assert_eq!(app.two_d_spectrum.as_ref().unwrap().f2.count, 32);
        run(
            "off('fn')\nwft2d('ptype','not2dc','nopars',1,0,0,0,0,0,1,0)",
            &mut app,
        );
        let resolved = app.two_d_spectrum.as_ref().unwrap().f2.count as f64 * 2.0;
        assert_eq!(
            app.processed_parameters().unwrap().number("fn"),
            Some(resolved)
        );
        run("wft2d('ptype','not2dc',1,0,0,0,0,0,1,0)", &mut app);
        assert!(app.processed_parameters().unwrap().is_active("lb"));
        assert_eq!(
            app.processed_parameters().unwrap().number("rp1"),
            Some(saved_rp1)
        );
        run(
            "create('rnCross','real') setvalue('rnCross',42) setvalue('sw1',6000) \
             groupcopy('current','processed','acquisition') \
             setgroup('rnCross','processing') setvalue('rnCross',84) setvalue('sw1',10000) \
             wft2d('ptype','not2dc',1,0,0,0,0,0,1,0)",
            &mut app,
        );
        assert_eq!(app.read_parameter("sw1", 1).unwrap(), Value::Real(6000.0));
        for tree in [
            app.current_parameters().unwrap(),
            app.processed_parameters().unwrap(),
        ] {
            assert_eq!(tree.group("rnCross"), Some(3));
            assert_eq!(tree.number("rnCross"), Some(84.0));
        }
        assert_eq!(
            app.processed_parameters().unwrap().number("sw1"),
            Some(6000.0)
        );
        let check_axis = |app: &App| {
            let axis = &app.two_d_spectrum.as_ref().unwrap().f1;
            assert_eq!(axis.unit(), "Hz");
            assert!((axis.at(0.0) - axis.at(axis.count as f64) - 6000.0).abs() < 1e-8);
        };
        check_axis(&app);
        run("dconi", &mut app);
        check_axis(&app);
        let saved = root.path().join("copied.fid");
        run(&format!("svf('{}')", saved.display()), &mut app);
        assert_eq!(
            fid::Parameters::open(&saved.join("procpar"))
                .unwrap()
                .number("sw1"),
            Some(6000.0)
        );
        assert_eq!(
            std::fs::read(saved.join("fid")).unwrap(),
            std::fs::read(archive.join("fid")).unwrap()
        );
        assert_eq!(std::fs::read(path).unwrap(), original);
        run(&format!("rt('{}')", archive.display()), &mut app);
        assert!(app.processed_parameters.is_none());

        run(
            "lb=8 fn=128 groupcopy('current','processed','processing')",
            &mut app,
        );
        let processed = app.processed_parameters().unwrap();
        assert_eq!(processed.number("lb"), Some(8.0));
        assert_eq!(processed.number("fn"), Some(128.0));
    }

    #[test]
    fn pbox_scalar_settings_are_available_to_plain_go() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/ddr/400mr-rf3-pboxonepul.par/procpar");
        let ctx = egui::Context::default();
        let profile = Profile {
            console: ConsoleFamily::Mr,
            ..Profile::default()
        };
        let mut app = App::with_profile(profile, ctx.clone());
        app.recall_parameters(fixture, false).unwrap();
        app.run_command("Hseq='spinal' aAsft3=1250 pwAsft3=85.2", false);
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        assert_eq!(
            app.read_parameter("Hseq", 1).unwrap(),
            Value::Text("spinal".into())
        );
        assert_eq!(app.recipe.get("aAsft3"), Some(&Value::Real(1250.0)));
        assert_eq!(app.recipe.get("pwAsft3"), Some(&Value::Real(85.2)));
    }

    #[test]
    fn groupcopy_matches_original_complete_records_and_live_trees() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/groupcopy");
        let source = fixtures.join("source.procpar");
        let saved = std::fs::read(fixtures.join("destination.procpar")).unwrap();
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("procpar");
        std::fs::write(&path, &saved).unwrap();
        let ctx = egui::Context::default();
        let mut app = App::with_profile(Profile::default(), ctx.clone());
        app.recall_parameters(path.clone(), false).unwrap();
        let run = |command: &str, app: &mut App| {
            app.run_command(command, false);
            settle(app, &ctx);
            assert!(
                app.last_error.is_none(),
                "{:?} from {command}",
                app.last_error
            );
        };
        let records = |text: &[u8]| {
            let text = std::str::from_utf8(text).unwrap();
            let lines = text.lines().collect::<Vec<_>>();
            let headers = lines
                .iter()
                .enumerate()
                .filter_map(|(index, line)| {
                    let fields = line.split_whitespace().collect::<Vec<_>>();
                    (fields.len() == 11 && fields[1].parse::<i16>().is_ok()).then_some(index)
                })
                .collect::<Vec<_>>();
            let mut result = BTreeMap::new();
            let ends = headers.iter().skip(1).copied().chain([lines.len()]);
            for (start, end) in headers.iter().copied().zip(ends) {
                let name = lines[start].split_whitespace().next().unwrap();
                if !name.starts_with("rn") {
                    continue;
                }
                let tokens = lines[start..end]
                    .iter()
                    .flat_map(|line| line.split_whitespace())
                    .map(str::to_owned)
                    .collect::<Vec<_>>();
                result.insert(name.to_owned(), tokens);
            }
            result
        };

        run(
            &format!(
                "fread('{}','usertree','reset') $r=17 \
                 groupcopy('usertree','current','all'):$r \
                 groupcopy('usertree','current','spin') \
                 groupcopy('usertree','current','acquisition') \
                 echo('copy returned',$r)",
                source.display(),
            ),
            &mut app,
        );
        assert!(
            app.transcript
                .lines()
                .any(|line| line == "copy returned 17")
        );
        let grouped = std::fs::read(fixtures.join("original-grouped.procpar")).unwrap();
        assert_eq!(
            records(&app.current_parameter_records().unwrap().0),
            records(&grouped)
        );

        run(
            "groupcopy('current','processed') groupcopy('usertree','current')",
            &mut app,
        );
        let full = std::fs::read(fixtures.join("original-full.procpar")).unwrap();
        assert_eq!(
            records(&app.current_parameter_records().unwrap().0),
            records(&full)
        );
        assert_eq!(
            records(app.processed_parameter_bytes().unwrap()),
            records(&grouped)
        );
        run("groupcopy('processed','current')", &mut app);
        assert_eq!(
            records(&app.current_parameter_records().unwrap().0),
            records(&grouped)
        );
        run(
            "groupcopy('temporary','processed') groupcopy('processed','current')",
            &mut app,
        );
        assert!(app.current_parameters().unwrap().iter().next().is_none());
        assert!(app.processed_parameters().unwrap().iter().next().is_none());
        app.run_command("groupcopy('current','current')", false);
        settle(&mut app, &ctx);
        assert!(app.last_error.as_deref().unwrap().contains("same tree"));
        assert_eq!(std::fs::read(path).unwrap(), saved);
    }

    #[test]
    fn paramcopy_matches_original_renamed_arrays_and_return_status() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/groupcopy");
        let source = fixtures.join("source.procpar");
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("procpar");
        std::fs::copy(&source, &path).unwrap();
        let ctx = egui::Context::default();
        let mut app = App::with_profile(Profile::default(), ctx.clone());
        app.recall_parameters(path, false).unwrap();
        app.run_command(
            &format!(
                "fread('{}','usertree','reset') paramcopy('rnBoth','rnClone','usertree'):$ok \
                 create('rnSecond','real') setprotect('rnSecond','set',15) paramcopy('rnClone','rnSecond') \
                 paramcopy('rnClone','rnBack','current','processed') paramcopy('rnBack','rnRestore','processed') \
                 paramcopy('rnAbsent','rnClone','usertree'):$missing echo('copy results',$ok,$missing)",
                source.display(),
            ),
            false,
        );
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        assert!(
            app.transcript
                .lines()
                .any(|line| line == "copy results 1 0")
        );
        let (current, _) = app.current_parameter_records().unwrap();
        let selected = fid::overlay_archive_records(&[], &current, |name, _| {
            matches!(name, "rnClone" | "rnSecond" | "rnRestore")
        })
        .unwrap();
        let original = std::fs::read(fixtures.join("original-paramcopy.procpar")).unwrap();
        let expected = fid::overlay_archive_records(&[], &original, |_, _| true).unwrap();
        let selected = std::str::from_utf8(&selected)
            .unwrap()
            .split_whitespace()
            .collect::<Vec<_>>();
        let expected = std::str::from_utf8(&expected)
            .unwrap()
            .split_whitespace()
            .collect::<Vec<_>>();
        assert_eq!(selected, expected);
        assert_eq!(
            app.processed_parameters()
                .unwrap()
                .values("rnBack")
                .unwrap(),
            ["one", "two"]
        );

        app.run_command(
            "$sentinel=37 paramcopy('rnClone','rnClone'):$again,$sentinel \
             paramcopy('rnClone','rnClone','current','usertree') echo('self copy',$again,$sentinel)",
            false,
        );
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        assert!(app.transcript.lines().any(|line| line == "self copy 1 37"));
        assert_eq!(
            app.user_parameters
                .as_ref()
                .unwrap()
                .parameters
                .values("rnClone")
                .unwrap(),
            ["one", "two"],
        );

        app.run_command("paramcopy('rnAbsent','rnClone')", false);
        settle(&mut app, &ctx);
        assert!(
            app.last_error
                .as_deref()
                .unwrap()
                .contains("does not exist")
        );
        assert_eq!(
            app.current_parameters().unwrap().values("rnClone").unwrap(),
            ["one", "two"]
        );

        let latin = b"rnFrom 2 2 8 0 0 1 1 0 1 64\n1 \"caf\xe9\"\n0\n";
        let ascii = b"rnTo 2 2 8 0 0 1 1 0 1 64\n1 \"abc\"\n0\n";
        let copied = fid::copy_archive_record(ascii, latin, "rnFrom", "rnTo")
            .unwrap()
            .unwrap();
        assert!(copied.windows(4).any(|bytes| bytes == b"caf\xe9"));
        assert_eq!(
            fid::Parameters::load_bytes(&copied).unwrap().text("rnTo"),
            Some("café")
        );
        let duplicate = [ascii.as_slice(), ascii.as_slice()].concat();
        assert!(fid::copy_archive_record(&duplicate, latin, "rnFrom", "rnTo").is_err());
    }

    #[test]
    fn rtv_copies_full_saved_records_and_runs_the_current_fixpar_once() {
        let root = tempfile::tempdir().unwrap();
        let runtime = root.path().join("system");
        std::fs::create_dir_all(runtime.join("maclib")).unwrap();
        std::fs::write(
            runtime.join("maclib/fixpar"),
            "echo('copied parameter callback')\n",
        )
        .unwrap();
        let archive =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/four-trace/raw-stock.fid");
        let template = root.path().join("incoming.par");
        std::fs::create_dir_all(&template).unwrap();
        let procpar = template.join("procpar");
        let fixture = b"phase 7 1 8 0 1 3 1 16384 0 64\n4 1 2 7 8\n3 1 2 7\n\
            testlabels 2 2 80 0 0 4 1 4 1 64\n2 \"one\" \"two words\"\n2 \"one\" \"two words\"\n\
            rfl 1 1 100 0 0 4 1 0 1 64\n1 19\n0\n\
             lvl 1 1 100 0 0 4 1 0 1 64\n1 37\n0\n";
        std::fs::write(&procpar, fixture).unwrap();
        let ctx = egui::Context::default();
        let mut app = App::with_profile(
            Profile {
                runtime,
                ..Profile::default()
            },
            ctx.clone(),
        );
        app.run_command(&format!("rt('{}')", archive.display()), false);
        settle(&mut app, &ctx);
        let path = app.current_procpar().unwrap();
        let original_trace = app.loaded.as_ref().unwrap().fid.points.clone();
        app.run_command("rp=13\nfn=128", false);
        settle(&mut app, &ctx);
        app.run_command(
            &format!("rtv('{}','phase','99','testlabels')", template.display()),
            false,
        );
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        assert_eq!(app.current_procpar(), Some(path));
        assert_eq!(
            app.current_parameters().unwrap().values("phase").unwrap(),
            ["1", "2", "7", "8"]
        );
        assert!(!app.current_parameters().unwrap().is_active("phase"));
        assert_eq!(
            app.current_parameters()
                .unwrap()
                .values("testlabels")
                .unwrap(),
            ["one", "two words"]
        );
        assert_eq!(app.read_parameter("rp", 1).unwrap(), Value::Real(13.0));
        assert_eq!(app.read_parameter("fn", 1).unwrap(), Value::Real(128.0));
        assert_eq!(app.loaded.as_ref().unwrap().fid.points, original_trace);
        assert_eq!(
            app.processed_parameters().unwrap().values("phase").unwrap(),
            ["1", "2"]
        );
        assert_eq!(
            app.transcript
                .lines()
                .filter(|line| line.contains("copied parameter callback"))
                .count(),
            1
        );

        app.run_command(
            &format!("rtv('{}','rfl','missing')", template.display()),
            false,
        );
        settle(&mut app, &ctx);
        assert!(
            app.last_error
                .as_deref()
                .unwrap()
                .contains("cannot retrieve variable missing")
        );
        assert_eq!(app.read_parameter("rfl", 1).unwrap(), Value::Real(19.0));
        assert_eq!(
            app.transcript
                .lines()
                .filter(|line| line.contains("copied parameter callback"))
                .count(),
            1
        );
        std::fs::write(
            root.path().join("system/maclib/fixpar"),
            "fixtures_missing_callback_command
",
        )
        .unwrap();
        app.run_command(
            &format!(
                "rtv('{}','rfl') echo('continued after fixpar')",
                template.display()
            ),
            false,
        );
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        assert!(app.transcript.contains("fixpar:"));
        assert!(app.transcript.contains("continued after fixpar"));
        app.build_plot();
        let before = app.curve.points[0].y;
        app.run_command(&format!("rtv('{}','lvl')", template.display()), false);
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        assert_ne!(app.curve.points[0].y, before);
        assert_eq!(app.loaded.as_ref().unwrap().fid.points, original_trace);
    }

    #[test]
    fn rtx_preserves_locked_current_parameters_and_reads_stock_solidspack_module() {
        let archive =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/four-trace/raw-stock.fid");
        let sample = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/saved-templates/solidspack-sample1");
        let root = tempfile::tempdir().unwrap();
        let seed = root.path().join("seed");
        std::fs::write(
            &seed,
            b"nuc1nt 1 1 1e7 -1e7 1 2 1 16384 1 64
1 16
0
              nuc2nt 1 1 100 0 1 2 1 0 1 64
1 42
0
",
        )
        .unwrap();
        let replacement = root.path().join("later");
        std::fs::create_dir(root.path().join("later.par")).unwrap();
        std::fs::create_dir(root.path().join("later.fid")).unwrap();
        std::fs::write(
            root.path().join("later.fid/procpar"),
            b"nuc2nt 1 1 100 0 1 2 1 0 1 64
1 24
0
              newsetting 7 1 8 0 1 3 1 24577 0 64
4 1 2 7 8
3 1 2 7
              optional 2 2 80 0 0 4 1 0 1 64
1 \"new\"
0
",
        )
        .unwrap();
        let ctx = egui::Context::default();
        let mut app = App::with_profile(
            Profile {
                runtime: root.path().to_owned(),
                ..Profile::default()
            },
            ctx.clone(),
        );
        app.run_command(&format!("rt('{}')", archive.display()), false);
        settle(&mut app, &ctx);
        let path = app.current_procpar();
        let before = app.loaded.as_ref().unwrap().fid.points.clone();
        for command in [
            format!("rtv('{}','nuc1nt','nuc2nt')", seed.display()),
            format!("rtx('{}','current','keep','noclear')", sample.display()),
            format!("rtx('{}')", replacement.display()),
        ] {
            app.run_command(&command, false);
            settle(&mut app, &ctx);
            assert!(app.last_error.is_none(), "{command} {:?}", app.last_error);
        }
        let current = app.current_parameters().unwrap();
        assert_eq!(current.number("nuc1nt"), Some(16.0));
        assert_eq!(current.number("nuc2nt"), Some(-1.0));
        assert_eq!(current.text("XXnusfilename"), Some("xx"));
        assert_eq!(current.values("newsetting").unwrap(), ["1", "2", "7", "8"]);
        assert!(!current.is_active("newsetting"));
        assert!(current.text("optional").is_none());
        let current_bytes = app.inova_template.as_ref().unwrap().bytes.clone();
        let records = std::str::from_utf8(&current_bytes).unwrap();
        assert!(records.contains("newsetting 7 1 8 0 1 3 1 8193 0 64"));
        assert!(records.contains(
            "nuc1nt 1 1 1e7 -1e7 1 2 1 16384 1 64
1 16
0"
        ));
        app.run_command(
            &format!("rtx('{}','current','rt','noclear')", replacement.display()),
            false,
        );
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        let current = app.current_parameters().unwrap();
        assert_eq!(current.number("nuc2nt"), Some(-1.0));
        assert_eq!(current.text("optional"), Some("new"));
        assert_eq!(app.current_procpar(), path);
        assert!(
            app.processed_parameters()
                .unwrap()
                .number("nuc1nt")
                .is_none()
        );
        assert_eq!(app.loaded.as_ref().unwrap().fid.points, before);
    }

    #[test]
    fn rtv_reads_full_local_arrays_and_preserves_legacy_noabort_returns() {
        let root = tempfile::tempdir().unwrap();
        let runtime = root.path().join("vnmr");
        std::fs::create_dir_all(runtime.join("maclib")).unwrap();
        let file = root.path().join("record");
        std::fs::write(
            &file,
            b"phase 7 1 8 0 1 3 1 0 1 64
3 1 2 8
0
            labels 2 2 80 0 0 4 1 0 1 64
2 \"one\" \"two words\"
0
",
        )
        .unwrap();
        let macro_path = runtime.join("maclib/readlocals");
        let name = file.display();
        std::fs::write(
            &macro_path,
            format!(
                "$a=11 $n=99 rtv('{name}','phase','$a'):$n echo('real-array',$n,$a[2],$a[3]) \
             rtv('{name}','noabort','phase','2e1'):$item echo('quoted-index',$item) \
             rtv('{name}','noabort','phase',' 2 '):$item echo('quoted-spaces',$item) \
             rtv('{name}','labels','$label'):$n echo('text-array',$n,$label[2]) \
             rtv('{name}','noabort','missing','$a'):$n echo('missing-parameter',$n,$a[2]) \
             $n=99 rtv('{name}.fid','noabort','phase','$a'):$n echo('missing-archive',$n,$a[2]) \
             $a[2]=7 echo('edited',$a[1],$a[2],$a[3])"
            ),
        )
        .unwrap();
        let ctx = egui::Context::default();
        let mut app = App::with_profile(
            Profile {
                runtime,
                ..Profile::default()
            },
            ctx.clone(),
        );
        app.run_command("readlocals", false);
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        for expected in [
            "real-array 3 2 8",
            "quoted-index 2",
            "quoted-spaces 2",
            "text-array 2 two words",
            "missing-parameter 0 2",
            "missing-archive 99 2",
            "edited 1 7 8",
        ] {
            assert!(
                app.transcript.contains(expected),
                "missing {expected}: {}",
                app.transcript
            );
        }
    }

    #[test]
    fn parameter_edit_commands_match_original_create_groups_and_array_destruction() {
        let archive =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/four-trace/raw-stock.fid");
        let ctx = egui::Context::default();
        let mut app = App::with_profile(Profile::default(), ctx.clone());
        let command = format!(
            "rt('{}')\n\
             create('rnReal','real'):$a create('rnFlag','flag'):$b create('rnDelay','delay')\n\
             create('rnFreq','frequency') create('rnInt','integer') create('rnPulse','pulse')\n\
             create('rnText','string','current','first'):$c\n\
             create('rnText','string','current','second'):$d echo('created',$a,$b,$c,$d,rnText)\n\
             setgroup('rnText','display') setgroup('rnDelay','processing')\n\
             setvalue('rnReal',3) setvalue('rnReal',8,2) setvalue('rnReal',5,3)\n\
             getvalue('rnReal','size','current'):$n echo('array',$n,rnReal[2],rnReal[3])\n\
             destroy('rnReal','current',2):$a\n\
             getvalue('rnReal','size','current'):$n echo('destroy-index',$a,$n,rnReal[2])\n\
             destroy('rnMissing'):$a echo('missing',$a)\n\
             setprotect('rnDelay','on',32) destroy('rnDelay'):$a echo('protected-destroy',$a)\n\
             setvalue('rnFlag','y')\n\
             create('rnReal','integer','usertree',63)\n\
             getvalue('rnReal','usertree'):$i echo('scratch',$i,'current',rnReal)",
            archive.display(),
        );
        app.run_command(&command, false);
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        for expected in [
            "created 1 1 1 0 first",
            "array 3 8 5",
            "destroy-index 1 2 5",
            "missing 0",
            "protected-destroy 1",
            "scratch 63 current 3",
        ] {
            assert!(
                app.transcript.lines().any(|line| line == expected),
                "Missing {expected}"
            );
        }
        let expected = include_bytes!("../tests/fixtures/parameter-editing/original.procpar");
        let parameters = fid::Parameters::load_bytes(expected).unwrap();
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("native.par");
        app.run_command(&format!("SVP('{}')", path.display()), false);
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        let bytes = std::fs::read(path.join("procpar")).unwrap();
        let saved = fid::Parameters::load_bytes(&bytes).unwrap();
        let original_masks = fid::archive_protection_masks(expected).unwrap();
        let native_masks = fid::archive_protection_masks(&bytes).unwrap();
        for (name, values) in parameters.iter() {
            assert_eq!(saved.values(name), Some(values), "{name}");
            assert_eq!(saved.group(name), parameters.group(name), "{name}");
            assert_eq!(saved.is_string(name), parameters.is_string(name), "{name}");
            assert_eq!(
                saved.bounds(name, &parameters),
                parameters.bounds(name, &parameters),
                "{name}"
            );
            assert_eq!(original_masks[name], native_masks[name], "{name}");
        }
        assert!(saved.values("rnDelay").is_none());
        assert!(
            app.processed_parameters()
                .unwrap()
                .values("rnReal")
                .is_none()
        );
    }

    #[test]
    fn parameter_limit_and_enum_commands_match_original_saved_metadata() {
        let archive =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/four-trace/raw-stock.fid");
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("conpar"),
            b"parmax 1 1 1e30 -1e30 0 2 1 262 1 64\n1 500\n0\n\
              parmin 1 1 1e30 -1e30 0 2 1 262 1 64\n1 0\n0\n\
              parstep 1 1 1e30 -1e30 0 2 1 262 1 64\n1 0\n0\n",
        )
        .unwrap();
        let path = root.path().join("metadata.par");
        let ctx = egui::Context::default();
        let profile = Profile {
            runtime: root.path().to_owned(),
            ..Profile::default()
        };
        let mut app = App::with_profile(profile, ctx.clone());
        app.run_command(&format!(
            "rt('{}') lp=11 setlimit('lp',36000,-36000,0) \
             create('rnRange','real') setlimit('rnRange',40,-10,0.125) \
             getlimit('rnRange','current'):$max,$min,$step,$ind \
             write('line3','direct %g %g %g %g',$max,$min,$step,$ind) \
             setlimit('rnRange',1) getlimit('rnRange'):$max,$min,$step,$ind \
             write('line3','indexed %g %g %g %g',$max,$min,$step,$ind) \
             setlimit('rnRange',40,-10,0.125) \
             create('rnIndexed') setlimit('rnIndexed',1) \
             create('rnRange','real','usertree',1) setlimit('rnRange',18,-2,0.5,'usertree') \
             getlimit('rnRange','usertree'):$max,$min,$step,$ind \
             write('line3','scratch %g %g %g %g',$max,$min,$step,$ind) \
             create('rnEnum','string','current','f1f3') \
             setenumeral('rnEnum',2,'f1f3','f2f3') setenumeral('rnEnum','add','f1f3') \
             setenumeral('rnEnum','add','f1f2') \
             create('rnFlag','flag') setenumeral('rnFlag',2,'y','n') \
             create('rnEmpty','string') setenumeral('rnEmpty',2,'one','two') setenumeral('rnEmpty',0) \
             SVP('{}')", archive.display(), path.display()), false);
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        for expected in [
            "direct 40 -10 0.125 0",
            "indexed 500 0 0 1",
            "scratch 18 -2 0.5 0",
        ] {
            assert!(
                app.transcript.lines().any(|line| line == expected),
                "{expected}"
            );
        }
        let saved = std::fs::read(path.join("procpar")).unwrap();
        let saved_params = fid::Parameters::load_bytes(&saved).unwrap();
        assert_eq!(app.read_parameter("lp", 1).unwrap(), Value::Real(11.0));
        assert_eq!(saved_params.number("lp"), Some(11.0));
        assert_eq!(
            saved_params.bounds("lp", &saved_params),
            Some((-36000.0, 36000.0))
        );
        let original =
            include_bytes!("../tests/fixtures/parameter-editing/original-metadata.procpar");
        let records = |bytes: &[u8]| {
            let selected = fid::overlay_archive_records(&[], bytes, |name, _| {
                matches!(name, "rnRange" | "rnEnum" | "rnFlag" | "rnEmpty")
            })
            .unwrap();
            std::str::from_utf8(&selected)
                .unwrap()
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        assert_eq!(records(&saved), records(original));
        let system = fid::Parameters::open(&root.path().join("conpar")).unwrap();
        assert_eq!(
            saved_params.limit_report("rnIndexed", Some(&system)),
            Some([500.0, 0.0, 0.0, 1.0])
        );
        std::fs::write(root.path().join("conpar"), b"broken").unwrap();
        app.run_command(
            "getlimit('rnRange','current'):$max echo('local',$max)",
            false,
        );
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        assert!(app.transcript.lines().any(|line| line == "local 40"));
        std::fs::write(
            root.path().join("conpar"),
            b"parmax 1 1 1e30 -1e30 0 2 1 262 1 64\n1 500\n0\n",
        )
        .unwrap();

        for (script, message) in [
            ("setlimit('rnRange',2)", "VNMR limit index must be in 1..=1"),
            (
                "setenumeral('rnFlag','add','yes')",
                "flag enumerals must be single characters",
            ),
            (
                "setprotect('rnEnum','on',512) setenumeral('rnEnum',0)",
                "setting for rnEnum is disallowed",
            ),
        ] {
            app.run_command(script, false);
            settle(&mut app, &ctx);
            assert!(
                app.last_error.as_ref().unwrap().contains(message),
                "{:?}",
                app.last_error
            );
        }
    }

    #[test]
    fn destroying_grouped_array_members_recalculates_saved_dimensions() {
        let archive =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/four-trace/raw-stock.fid");
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("native.par");
        let ctx = egui::Context::default();
        let mut app = App::with_profile(Profile::default(), ctx.clone());
        app.run_command(
            &format!(
                "rt('{}') create('rnA') create('rnB') create('rnC') \
                 setvalue('rnA',1) setvalue('rnA',2,2) \
                 setvalue('rnB',3) setvalue('rnB',4,2) \
                 setvalue('rnC',5) setvalue('rnC',6,2) setvalue('rnC',7,3) \
                 setvalue('ni',4) setvalue('ni2',2) create('rcvrs','string','current','yy') \
                 setvalue('array','(rnA,rnB),rnC') \
                 destroy('rnA'):$a write('line3','first %d %s %g %g %g',$a,array,arraydim,arrayelemts,acqcycles) \
                 destroy('rnC'):$a write('line3','second %d %s %g %g %g',$a,array,arraydim,arrayelemts,acqcycles) \
                 write('line3','gain %g %d %% %s',1.25,4.9,'ok'):$msg \
                 write('line3','returned <%s>',$msg) SVP('{}')",
                archive.display(), path.display(),
            ),
            false,
        );
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        for line in [
            "first 1 rnB,rnC 48 4 48",
            "second 1 rnB 16 3 16",
            "returned <gain 1.25 4 % ok>",
        ] {
            assert!(
                app.transcript.lines().any(|actual| actual == line),
                "{line}"
            );
        }
        assert!(
            !app.transcript
                .lines()
                .any(|line| line == "gain 1.25 4 % ok")
        );
        let loaded = fid::Parameters::open(&path.join("procpar")).unwrap();
        let expected = include_bytes!("../tests/fixtures/parameter-editing/original-array.procpar");
        for (name, values) in fid::Parameters::load_bytes(expected).unwrap().iter() {
            assert_eq!(loaded.values(name), Some(values), "{name}");
        }
        assert!(loaded.values("rnA").is_none() && loaded.values("rnC").is_none());
    }

    #[test]
    fn psg_current_labels_follow_the_original_snapshot_and_keep_newer_edits() {
        let root = tempfile::tempdir().unwrap();
        let original = root.path().join("procpar");
        let other = root.path().join("other-procpar");
        let source = b"chHtppm 2 2 8 0 0 2 1 16384 1 64\n1 \"obs\"\n0\n\
            chYtppm 2 2 8 0 0 2 1 16384 1 64\n1 \"obs\"\n0\n";
        std::fs::write(&original, source).unwrap();
        std::fs::write(&other, source).unwrap();
        let mut app = App::with_profile(Profile::default(), egui::Context::default());
        app.recall_parameters(original.clone(), false).unwrap();
        app.processed_parameters = Some(ParameterRecords::load(source.to_vec()).unwrap());
        let labels = || {
            [("chHtppm", "dec"), ("chYtppm", "dec2")]
                .into_iter()
                .map(|(name, channel)| (name, psg::custom::AcquisitionValue::Channel(channel)))
                .collect()
        };
        let origin = |app: &App| {
            let (bytes, _) = app.current_parameter_snapshot().unwrap();
            app.capture_psg_current_origin(app.current_procpar().unwrap(), bytes.clone())
        };
        let launch = origin(&app);
        app.recipe.insert("rp".to_owned(), Value::Real(35.0));
        app.apply_psg_current_edits(&launch, labels()).unwrap();
        assert_eq!(
            app.current_parameters().unwrap().text("chHtppm"),
            Some("dec")
        );
        assert_eq!(
            app.current_parameters().unwrap().text("chYtppm"),
            Some("dec2")
        );
        assert_eq!(app.recipe.get("rp"), Some(&Value::Real(35.0)));
        assert_eq!(
            app.processed_parameters().unwrap().text("chHtppm"),
            Some("obs")
        );

        app.recall_parameters(original.clone(), false).unwrap();
        let launch = origin(&app);
        app.recall_parameters(other, false).unwrap();
        app.apply_psg_current_edits(&launch, labels()).unwrap();
        assert_eq!(
            app.current_parameters().unwrap().text("chHtppm"),
            Some("obs")
        );

        app.recall_parameters(original.clone(), false).unwrap();
        let launch = origin(&app);
        app.recall_parameters(original.clone(), false).unwrap();
        app.apply_psg_current_edits(&launch, labels()).unwrap();
        assert_eq!(
            app.current_parameters().unwrap().text("chHtppm"),
            Some("obs")
        );

        let launch = origin(&app);
        app.recipe_active.insert("chHtppm".to_owned(), false);
        app.apply_psg_current_edits(&launch, labels()).unwrap();
        assert_eq!(
            app.current_parameters().unwrap().text("chHtppm"),
            Some("obs")
        );
        assert_eq!(
            app.current_parameters().unwrap().text("chYtppm"),
            Some("dec2")
        );
        assert_eq!(app.recipe_active.get("chHtppm"), Some(&false));
        assert_eq!(std::fs::read(original).unwrap(), source);
    }

    #[test]
    fn native_parameter_types_match_vnmr_and_stock_macros() {
        let root = tempfile::tempdir().unwrap();
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/common/maclib");
        let runtime = root.path().join("runtime");
        let archive =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/three-d/dense.fid");
        let original = include_str!("../tests/fixtures/parameter-type.procpar");
        std::fs::create_dir_all(runtime.join("maclib")).unwrap();
        for name in ["isreal", "isstring"] {
            std::fs::copy(source.join(name), runtime.join("maclib").join(name)).unwrap();
        }
        let global = root.path().join("global");
        std::fs::write(&global, "rnTypeGlobal 3 1 1000 0 1 2 1 0 1 64\n1 17\n0\n").unwrap();
        std::fs::write(
            runtime.join("conpar"),
            "rnTypeSystem 7 1 1000 0 1 2 1 0 1 64\n1 24\n0\n\
             rnFlagSystem 4 2 1 0 0 2 1 0 1 64\n1 \"y\"\n0\n",
        )
        .unwrap();
        let ctx = egui::Context::default();
        let profile = Profile {
            runtime,
            inova_globals: global,
            ..Profile::default()
        };
        let mut app = App::with_profile(profile, ctx.clone());
        let saved = root.path().join("rust-saved.par");
        app.run_command(&format!(
            "rt('{}') create('rnTypePulse','pulse','current',7.25) create('rnTypeFreq','frequency','current',42.5) \
             create('rnTypeText','string','current','y') gettype('rnTypePulse'):$t,$n echo('before',$t,$n) \
             settype('rnTypePulse, rnTypeFreq','real') settype('rnTypeText','flag') \
             gettype('rnTypeText'):$t,$n echo('flag',$t,$n) gettype('rnTypeGlobal'):$t,$n echo('global',$t,$n) \
             gettype('rnTypeSystem'):$t,$n echo('system',$t,$n) \
             gettype('rnTypeMissing'):$t,$n echo('missing',$t,$n) \
             isreal('rnTypePulse'):$a isstring('rnTypeText'):$b echo('macros',$a,$b) \
             isreal('rnTypeSystem','systemglobal'):$a isstring('rnFlagSystem','systemglobal'):$b \
             echo('system macros',$a,$b) SVP('{}')",
            archive.display(), saved.display()
        ), false);
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        for expected in [
            "before 6 pulse",
            "flag 4 flag",
            "global 3 delay",
            "system 7 integer",
            "missing 0 undefined",
            "macros 1 1",
            "system macros 1 1",
        ] {
            assert!(
                app.transcript.lines().any(|line| line == expected),
                "{}",
                app.transcript
            );
        }
        let rust_saved = std::fs::read_to_string(saved.join("procpar")).unwrap();
        for name in ["rnTypePulse", "rnTypeFreq", "rnTypeText"] {
            let record = |source: &str| {
                source
                    .lines()
                    .skip_while(|line| !line.starts_with(&format!("{name} ")))
                    .take(3)
                    .map(|line| line.trim_end().to_owned())
                    .collect::<Vec<_>>()
            };
            assert_eq!(record(&rust_saved), record(original), "{name}");
        }
        app.run_command(
            "settype('rnTypePulse rnTypeText rnTypeFreq','frequency')",
            false,
        );
        settle(&mut app, &ctx);
        assert!(
            app.last_error
                .as_deref()
                .unwrap()
                .contains("cannot change the basic type")
        );
        let params = app.current_parameters().unwrap();
        assert_eq!(params.subtype("rnTypePulse"), Some(5));
        assert_eq!(params.subtype("rnTypeText"), Some(4));
        assert_eq!(params.subtype("rnTypeFreq"), Some(1));
    }

    #[test]
    fn setprotect_uses_current_and_user_metadata_without_changing_values() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("procpar");
        let records = b"aProtect 1 1 100 0 1 1 1 0 1 64\n1 7\n0\n\
            bProtect 1 1 100 0 1 1 1 0 1 64\n1 11\n0\n\
            cProtect 1 1 100 0 1 1 1 0 1 64\n1 20\n0\n";
        std::fs::write(&path, records).unwrap();
        let ctx = egui::Context::default();
        let mut app = App::with_profile(Profile::default(), ctx.clone());
        app.run_command(&format!("fread('{}','current')", path.display()), false);
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        app.run_command(
            "setprotect('aProtect bProtect','set',16385)\n\
             setprotect('cProtect','set',18434)\n\
             setprotect('aProtect','getval'):$a setprotect('bProtect','ison',16384):$b\n\
             setprotect('absentProtect','getval'):$c setprotect('absentProtect','ison',1):$d\n\
             echo('before',$a,$b,$c,$d)\n\
             setprotect('aProtect, bProtect','off',16384) setprotect('aProtect','on',4)\n\
             setprotect('aProtect','getval'):$a setprotect('bProtect','getval'):$b\n\
             setprotect('cProtect','getval'):$c echo('off',$a,$b,$c)\n\
             setprotect('ignored','clear',16384)\n\
             setprotect('cProtect','getval'):$c echo('clear',$a,$b,$c)\n\
             setprotect('aProtect,cProtect,bProtect','off',1)",
            false,
        );
        settle(&mut app, &ctx);
        assert!(
            app.last_error
                .as_ref()
                .unwrap()
                .contains("protection setting for cProtect is disallowed")
        );
        for expected in ["before 16385 1 0 -1", "off 5 1 18434", "clear 5 1 2050"] {
            assert!(app.transcript.lines().any(|line| line == expected));
        }
        app.run_command(
            &format!(
                "fread('{}','usertree')\n\
                 setprotect('aProtect','on',8,'usertree')\n\
                 setprotect('aProtect','getval','usertree'):$u\n\
                 setprotect('aProtect','getval'):$a setprotect('bProtect','getval'):$b\n\
                 setprotect('ignored','list',1):$list\n\
                 echo('separate',$u,$a,$b,$list)\n\
                 echo('values',aProtect,bProtect,cProtect)",
                path.display()
            ),
            false,
        );
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        assert!(app.transcript.contains("separate 8 4 1 bProtect "));
        assert!(app.transcript.contains("values 7 11 20"));
        assert_eq!(std::fs::read(path).unwrap(), records);
        let indexed = root.path().join("indexed.procpar");
        std::fs::write(&indexed, b"indexed 1 1 1 1 1 2 1 0 1 64\n1 20\n0\n").unwrap();
        app.run_command(
            &format!(
                "fread('{}','current') setprotect('indexed','set',-1)",
                indexed.display()
            ),
            false,
        );
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        let mut system = fid::Parameters::default();
        system.set("parmin", "10".into());
        system.set("parmax", "31".into());
        assert_eq!(
            app.current_parameters().unwrap().bounds("indexed", &system),
            Some((10.0, 31.0))
        );

        let stored =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/four-trace/raw-stock.fid");
        let archive = root.path().join("inactive-fn.fid");
        std::fs::create_dir(&archive).unwrap();
        std::fs::copy(stored.join("fid"), archive.join("fid")).unwrap();
        let saved = std::fs::read(stored.join("procpar")).unwrap();
        let inactive = crate::fid::edit_archive_parameters(
            saved,
            &std::collections::BTreeMap::new(),
            &std::collections::BTreeMap::from([("fn".to_owned(), false)]),
            true,
        )
        .unwrap();
        std::fs::write(archive.join("procpar"), inactive).unwrap();
        app.run_command(&format!("rt('{}')", archive.display()), false);
        settle(&mut app, &ctx);
        assert!(!app.current_parameters().unwrap().is_active("fn"));
        app.run_command(
            "setprotect('fn','on',16384) off('fn','current'):$inactive echo('still inactive',$inactive)",
            false,
        );
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        assert!(app.transcript.contains("still inactive 1"));
        let acquired = &app.loaded.as_ref().unwrap().dataset.params;
        assert!(!app.processing_parameters(acquired).is_active("fn"));
    }

    #[test]
    fn fread_uses_session_tree_and_stock_getdim_can_read_an_archive_path() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let root = tempfile::tempdir().unwrap();
        let runtime = root.path().join("vnmr");
        std::fs::create_dir_all(runtime.join("maclib")).unwrap();
        let stock = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("src/common/maclib/getdim");
        std::fs::copy(stock, runtime.join("maclib/getdim")).unwrap();
        let data = fixtures.join("four-trace/raw-stock.fid");
        let isolated = root.path().join("isolated");
        std::fs::write(
            &isolated,
            b"sw1 1 1 8192 0 1 2 1 0 0 64
2 4242 4343
0
",
        )
        .unwrap();
        let ctx = egui::Context::default();
        let mut app = App::with_profile(
            Profile {
                runtime,
                ..Profile::default()
            },
            ctx.clone(),
        );
        app.run_command(&format!("rt('{}')", data.display()), false);
        settle(&mut app, &ctx);
        let initial_sw = app.current_parameters().unwrap().number("sw1");
        let initial_ni = app.current_parameters().unwrap().number("ni").unwrap();
        let data_before = app.loaded.as_ref().unwrap().fid.points.clone();
        let current_path = app.current_procpar();
        app.run_command(
            &format!(
                "fread('{}','usertree') getvalue('sw1',2,'usertree'):$sw echo($sw)",
                isolated.display(),
            ),
            false,
        );
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        assert!(app.transcript.contains("4343"));
        app.run_command(
            &format!(
                "getdim('{}'):$dim,$n1,$n2,$n3 echo($dim,$n1,$n2,$n3) exists('sw1','parameter','usertree'):$e echo('scratch-count',$e)",
                data.display(),
            ), false,
        );
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        assert!(
            app.transcript.contains(&format!("2 {initial_ni} 0 0")),
            "{}",
            app.transcript
        );
        assert!(
            app.transcript.contains("scratch-count 0"),
            "{}",
            app.transcript
        );
        assert!(app.user_parameters.is_none());
        assert_eq!(app.current_parameters().unwrap().number("sw1"), initial_sw);
        assert_eq!(app.current_procpar(), current_path);
        assert_eq!(app.loaded.as_ref().unwrap().fid.points, data_before);
        app.run_command(
            &format!(
                "$dim=9 $n1=55 getdim('{}'):$dim,$n1 echo('missing',$dim,$n1)",
                root.path().join("missing.fid").display(),
            ),
            false,
        );
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        assert!(
            app.transcript.contains("missing 0 55"),
            "{}",
            app.transcript
        );
    }

    #[test]
    fn fread_value_merge_preserves_record_metadata_and_reset_is_atomic() {
        let root = tempfile::tempdir().unwrap();
        let current = root.path().join("current");
        std::fs::write(
            &current,
            b"width 7 1 8 0 1 2 1 24577 0 64
2 1 2
2 1 2
",
        )
        .unwrap();
        let other = root.path().join("other");
        std::fs::write(
            &other,
            b"width 1 1 99 0 0 2 1 0 1 64
3 7 8 9
0
            fresh 2 2 80 0 0 4 1 0 1 64
1 \"fresh string\"
0
",
        )
        .unwrap();
        let malformed = root.path().join("malformed");
        std::fs::write(
            &malformed,
            b"incomplete header
",
        )
        .unwrap();
        let ctx = egui::Context::default();
        let mut app = App::with_profile(
            Profile {
                runtime: root.path().to_owned(),
                ..Profile::default()
            },
            ctx.clone(),
        );
        for command in [
            format!("fread('{}','usertree')", current.display()),
            format!(
                "fread('{}','usertree','acquisition','value')",
                other.display()
            ),
            format!("fread('{}','usertree','newonly')", other.display()),
        ] {
            app.run_command(&command, false);
            settle(&mut app, &ctx);
            assert!(app.last_error.is_none(), "{command} {:?}", app.last_error);
        }
        let tree = app.user_parameters.as_ref().unwrap();
        assert!(!tree.parameters.is_active("width"));
        assert_eq!(tree.parameters.values("width").unwrap(), ["7", "8", "9"]);
        assert_eq!(tree.parameters.text("fresh"), Some("fresh string"));
        let before = tree.bytes.clone();
        assert!(std::str::from_utf8(&before).unwrap().contains(
            "width 7 1 8 0 1 2 1 24577 0 64
3 7 8 9
2 1 2"
        ));
        app.run_command(
            &format!("fread('{}','usertree','reset')", malformed.display()),
            false,
        );
        settle(&mut app, &ctx);
        assert!(app.last_error.is_some());
        assert_eq!(app.user_parameters.as_ref().unwrap().bytes, before);
        app.run_command(
            &format!("fread('{}','usertree','reset','display')", other.display()),
            false,
        );
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        let tree = app.user_parameters.as_ref().unwrap();
        assert!(tree.parameters.values("width").is_none());
        assert_eq!(tree.parameters.text("fresh"), Some("fresh string"));
    }

    #[test]
    fn four_trace_raw_and_stock_macro_transforms_match_original_vnmr() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/four-trace");
        let root = tempfile::tempdir().unwrap();
        let runtime = root.path().join("system");
        std::fs::create_dir_all(runtime.join("maclib")).unwrap();
        let legacy = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("src/common/maclib/gHMBCmeAD_process");
        let stock_macro = include_bytes!("../tests/fixtures/four-trace/gHMBCmeAD_process");
        if legacy.is_file() {
            assert_eq!(std::fs::read(legacy).unwrap(), stock_macro);
        }
        std::fs::write(runtime.join("maclib/gHMBCmeAD_process"), stock_macro).unwrap();
        let ctx = egui::Context::default();
        let mut app = App::with_profile(
            Profile {
                runtime,
                ..Profile::default()
            },
            ctx.clone(),
        );
        const ASYMMETRIC: &str =
            "1.25 -0.5 -0.25 -0.75 0.5 0.25 -0.125 0.75 0.25 -0.5 0.5 -1 0.125 0.625 1.25 0.375";
        const STOCK: &str = "1 0 1 0 0 0 0 0 0 -1 0 1 0 0 0 0";
        let raw = ASYMMETRIC.replace(' ', ",");
        for (label, command, reference) in [
            ("raw-stock", format!("wft2d({raw})"), "raw-asymmetric"),
            ("raw-stock", format!("wft2d('ptype',{raw})"), "raw-ptype"),
            (
                "raw-stock",
                format!("f1coef='{ASYMMETRIC}'\noff('f1coef')\nwft2da"),
                "raw-asymmetric",
            ),
            (
                "raw-stock",
                format!("wft2da('ntype','{ASYMMETRIC}')"),
                "raw-ptype",
            ),
            (
                "raw-stock",
                format!("f1coef='{ASYMMETRIC}'\ngHMBCmeAD_process\nwft2da"),
                "raw-stock",
            ),
            ("receiver-x", "wft2da".into(), "receiver-x"),
            ("receiver-y", "wft2da".into(), "receiver-y"),
        ] {
            let path = fixtures.join(format!("{label}.fid"));
            app.run_command(&format!("rt('{}')", path.display()), false);
            settle(&mut app, &ctx);
            let before = app.loaded.as_ref().unwrap().fid.points.clone();
            app.run_command(&command, false);
            settle(&mut app, &ctx);
            assert!(app.last_error.is_none(), "{command}: {:?}", app.last_error);
            two_d::verify_reference_grid(
                app.two_d_spectrum.as_ref().unwrap(),
                &std::fs::read(fixtures.join(format!("{reference}.dat"))).unwrap(),
                &command,
                1e-5,
            );
            assert_eq!(app.loaded.as_ref().unwrap().fid.points, before);
            assert_eq!(
                app.current_parameters().unwrap().number("arraydim"),
                Some(32.0)
            );
            assert_eq!(app.processed_parameters().unwrap().number("ni"), Some(8.0));
            if command.contains("off('f1coef')") {
                assert!(!app.processed_parameters().unwrap().is_active("f1coef"));
                assert_eq!(
                    app.processed_parameters().unwrap().text("f1coef"),
                    Some(ASYMMETRIC)
                );
            } else if command.contains("gHMBCmeAD_process") || command.starts_with("wft2d('ptype'")
            {
                assert_eq!(
                    app.processed_parameters().unwrap().text("f1coef"),
                    Some(STOCK)
                );
            }
        }

        let stock_fid = fixtures.join("raw-stock.fid");
        let original = std::fs::read(stock_fid.join("procpar")).unwrap();
        let recall = root.path().join("changed.par");
        std::fs::create_dir_all(&recall).unwrap();
        let save_template = |matrix: &str, filter: bool| {
            let recipe = BTreeMap::from([("f1coef".into(), Value::Text(matrix.to_owned()))]);
            let activated = BTreeMap::from([("f1coef".into(), false), ("ssfilter".into(), filter)]);
            let bytes =
                fid::edit_archive_parameters(original.clone(), &recipe, &activated, false).unwrap();
            std::fs::write(recall.join("procpar"), bytes).unwrap();
        };
        let malformed = format!("bad {}", "0 ".repeat(15));
        save_template(&malformed, false);
        app.run_command(&format!("rt('{}')", stock_fid.display()), false);
        settle(&mut app, &ctx);
        app.run_command(&format!("rtp('{}')", recall.display()), false);
        settle(&mut app, &ctx);
        app.run_command(&format!("wft2da('{ASYMMETRIC}')"), false);
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        assert_eq!(
            app.processed_parameters().unwrap().text("f1coef"),
            Some(malformed.as_str())
        );

        app.run_command(&format!("f1coef='{ASYMMETRIC}'\nwft2da"), false);
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        assert!(!app.processed_parameters().unwrap().is_active("f1coef"));
        let previous = app.contour_id;
        save_template(STOCK, true);
        app.run_command(&format!("rtp('{}')", recall.display()), false);
        settle(&mut app, &ctx);
        app.run_command("wft2da", false);
        settle(&mut app, &ctx);
        assert!(
            app.last_error
                .as_deref()
                .unwrap()
                .contains("ssfilter enabled")
        );
        assert_eq!(app.contour_id, previous);
        assert_eq!(
            app.processed_parameters().unwrap().text("f1coef"),
            Some(ASYMMETRIC)
        );
    }

    #[test]
    fn queries_vnmr_parameter_trees_and_runs_the_stock_presat_and_wet_macros() {
        let originals = Path::new(env!("CARGO_MANIFEST_DIR")).join("../src");
        let root = tempfile::tempdir().unwrap();
        let runtime = root.path().join("runtime");
        std::fs::create_dir_all(runtime.join("maclib")).unwrap();
        for name in ["iscppresat", "iscpwet"] {
            std::fs::copy(
                originals.join("common/maclib").join(name),
                runtime.join("maclib").join(name),
            )
            .unwrap();
        }
        let globals = root.path().join("global");
        std::fs::write(&globals, b"globaltest 1 1 90 0 0 2 1 0 1 64\n2 7 8\n0\n").unwrap();
        let recall = root.path().join("working.par");
        std::fs::create_dir(&recall).unwrap();
        std::fs::write(
            recall.join("procpar"),
            b"apptype 2 2 32 0 0 2 1 0 1 64\n1 \"lstd1D\"\n0\npslabel 2 2 32 0 0 2 1 0 1 64\n1 \"WET\"\n0\n",
        )
        .unwrap();
        let ctx = egui::Context::default();
        let mut app = App::with_profile(
            Profile {
                runtime,
                inova_globals: globals,
                ..Profile::default()
            },
            ctx.clone(),
        );
        let acquired = originals.join("craft/fidlib/FermBroth/D0/D0_PRESAT_01.fid");
        let recall_command = format!(
            "rt('{}')\nRTP('{}','nomenu')",
            acquired.display(),
            recall.display()
        );
        app.run_command(&recall_command, false);
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        app.run_command(
            "iscppresat('processed'):$presat\niscpwet('processed'):$oldwet\niscpwet('current'):$newwet\necho('macros',$presat,$oldwet,$newwet)\n\
             getvalue('pslabel'):$saved,$present\ngetvalue('pslabel','current'):$current\necho('trees',$saved,$present,$current)\n\
             getvalue('globaltest',2.9,'global'):$indexed,$present\necho('global index',$indexed,$present)\n\
             $first='keep'\ngetvalue('missing'):$first,$present\necho('missing',$first,$present)\n\
             getvalue('globaltest',0,'global'):$first,$present\necho('out of range',$first,$present)\n\
             $untouched=17\ngetvalue('globaltest','size','global'):$size,$untouched\necho('size',$size,$untouched)\n\
             getvalue('missing','size','processed'):$size\necho('missing size',$size)\n\
             strstr('ababa','aba','last'):$offset,$prefix,$suffix\necho('last',$offset,$prefix)\nif ($suffix='') then echo('empty suffix') endif\n\
             strstr('',''):$empty\necho('empty',$empty)",
            false,
        );
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        for expected in [
            "macros 1 0 1",
            "trees PRESAT 1 WET",
            "global index 8 1",
            "missing keep 0",
            "out of range keep 0",
            "size 2 17",
            "missing size 0",
            "last 3 ab",
            "empty suffix",
            "empty 1",
        ] {
            assert!(
                app.transcript.lines().any(|line| line == expected),
                "{expected}: {}",
                app.transcript
            );
        }
        app.run_command("getvalue('missing'):$value", false);
        settle(&mut app, &ctx);
        assert!(
            app.last_error
                .as_deref()
                .is_some_and(|error| error.contains("doesn't exist"))
        );
    }

    #[test]
    fn runs_the_shipped_rtppar_macro_and_preserves_open_data() {
        let root = tempfile::tempdir().unwrap();
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/common");
        let runtime = root.path().join("runtime");
        std::fs::create_dir_all(runtime.join("maclib")).unwrap();
        std::fs::create_dir_all(runtime.join("parlib/Settancpx.par")).unwrap();
        for file in ["maclib/rtppar", "parlib/Settancpx.par/procpar"] {
            std::fs::copy(source.join(file), runtime.join(file)).unwrap();
        }
        let ctx = egui::Context::default();
        let mut app = App::with_profile(
            Profile {
                runtime,
                ..Profile::default()
            },
            ctx.clone(),
        );
        let user = root.path().join("user");
        std::fs::create_dir(&user).unwrap();
        std::fs::write(
            user.join("maclib"),
            b"This early search location is not a directory\n",
        )
        .unwrap();
        app.user_directory = Some(user);
        app.run_command("exists('seqfil','parameter'):$empty\nexists('systemdir','parameter','global'):$system\necho('before',$empty,$system)\nrtppar('Settancpx','nomenu'):$ok\necho('first recall',$ok)", false);
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        assert!(app.transcript.lines().any(|line| line == "first recall 1"));
        assert!(app.transcript.lines().any(|line| line == "before 0 1"));
        assert!(app.loaded.is_none());
        assert_eq!(
            app.read_parameter("seqfil", 1).unwrap(),
            Value::Text("tancpx".into())
        );
        let acquired = source.join("fidlib/fid1d.fid");
        app.run_command(&format!("rt('{}')", acquired.display()), false);
        settle(&mut app, &ctx);
        let raw = app.loaded.as_ref().unwrap().fid.points.clone();
        let sequence = app.read_parameter("seqfil", 1).unwrap();
        app.run_command(
            "rtppar('Settancpx','nomenu'):$ok\necho('loaded',$ok)",
            false,
        );
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        assert!(app.transcript.contains("loaded 1"));
        assert_ne!(app.read_parameter("seqfil", 1).unwrap(), sequence);
        assert_eq!(
            app.read_parameter("seqfil", 1).unwrap(),
            Value::Text("tancpx".into())
        );
        assert_eq!(app.read_parameter("sw", 1).unwrap(), Value::Real(50000.0));
        assert_eq!(app.loaded.as_ref().unwrap().fid.points, raw);
        assert_eq!(
            app.loaded.as_ref().unwrap().dataset.params.number("nt"),
            Some(8.0)
        );

        let missing = "RustNmrjNoSuchParameterSet";
        app.run_command(&format!("$path='keep'\nexists('{missing}','parlib'):$found,$path\necho('no path',$found,$path)\nexists('{missing}','maclib','fallback'):$fallback,$path\necho('fallback',$fallback,$path)\nrtppar('{missing}'):$ok\necho('return',$ok)\nrtppar('{missing}')"), false);
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        assert!(app.transcript.lines().any(|line| line == "no path 0 keep"));
        assert!(
            app.transcript
                .lines()
                .any(|line| line == "fallback fallback keep")
        );
        assert!(app.transcript.lines().any(|line| line == "return 0"));
        let message = format!("rtppar: could not find '{missing}'");
        assert!(app.transcript.lines().any(|line| line == message));
    }

    #[test]
    fn recalling_parameters_preserves_acquired_data_and_uses_the_new_acquisition_template() {
        let root = tempfile::tempdir().unwrap();
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../src/common");
        let acquired = root.path().join("acquired.fid");
        let recall = root.path().join("recall.fid");
        let backing = root.path().join("backing-procpar");
        std::fs::create_dir(&acquired).unwrap();
        std::fs::create_dir(&recall).unwrap();
        for file in ["fid", "procpar"] {
            std::fs::copy(
                source.join("fidlib/fid1d.fid").join(file),
                acquired.join(file),
            )
            .unwrap();
        }
        std::fs::write(acquired.join("log"), b"Original acquisition log\n").unwrap();
        std::fs::write(acquired.join("sampling.sch"), b"0\n2\n4\n").unwrap();
        std::fs::copy(acquired.join("fid"), recall.join("fid")).unwrap();
        std::fs::copy(source.join("par400/tests/H1sn.par/procpar"), &backing).unwrap();
        std::os::unix::fs::symlink(&backing, recall.join("procpar")).unwrap();
        std::fs::write(recall.join("text"), b"Recalled notes\n").unwrap();
        let ctx = egui::Context::default();
        let mut app = App::with_profile(
            Profile {
                console: ConsoleFamily::Mr,
                ..Profile::default()
            },
            ctx.clone(),
        );
        app.run_command(&format!("RT('{}')", acquired.display()), false);
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        let trace = app.loaded.as_ref().unwrap().fid.points.clone();
        assert_eq!(app.read_parameter("nt", 1).unwrap(), Value::Real(8.0));
        app.run_command("sw=5000", false);
        settle(&mut app, &ctx);
        assert_eq!(app.read_parameter("sw", 1).unwrap(), Value::Real(5000.0));
        app.run_command("lb=0.25", false);
        let loaded = app.loaded.as_ref().unwrap();
        let mut processing = loaded.dataset.params.clone();
        processing.set("lb", "0.25".into());
        let expected_before_recall = fid::Processing {
            params: processing,
            weighted: true,
            dc: None,
        }
        .transform(
            &loaded.fid,
            Some(131072),
            loaded.dataset.header.status & 0x80 != 0,
        )
        .unwrap();
        app.run_command("wft", false);
        settle(&mut app, &ctx);
        assert_eq!(
            app.read_parameter("sw", 1).unwrap(),
            Value::Real(8012.82051282)
        );
        assert_eq!(
            app.loaded.as_ref().unwrap().spectrum.as_deref(),
            Some(expected_before_recall.as_slice())
        );

        app.run_command(&format!("RTP('{}','nomenu')", recall.display()), false);
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        assert_eq!(
            app.current_procpar().unwrap(),
            recall.canonicalize().unwrap().join("procpar")
        );
        assert_eq!(app.read_parameter("nt", 1).unwrap(), Value::Real(1.0));
        assert_eq!(app.read_parameter("lb", 1).unwrap(), Value::Real(1.06));
        assert_eq!(app.loaded.as_ref().unwrap().fid.points, trace);
        assert_eq!(
            app.loaded.as_ref().unwrap().dataset.directory,
            acquired.canonicalize().unwrap()
        );

        let recall_parameters = std::fs::read(recall.join("procpar")).unwrap();
        app.run_command(&format!("svf('{}','force')", recall.display()), false);
        settle(&mut app, &ctx);
        assert!(
            app.last_error
                .as_deref()
                .unwrap()
                .contains("outside the currently recalled parameter set")
        );
        assert_eq!(
            std::fs::read(recall.join("procpar")).unwrap(),
            recall_parameters
        );

        std::fs::copy(acquired.join("procpar"), &backing).unwrap();
        std::fs::copy(
            source.join("par400/tests/H1sn.par/procpar"),
            acquired.join("procpar"),
        )
        .unwrap();
        assert_eq!(app.read_parameter("nt", 1).unwrap(), Value::Real(1.0));
        app.run_command("rp=52", false);
        assert_eq!(app.phase, 52.0);
        assert_eq!(app.read_parameter("rp", 1).unwrap(), Value::Real(52.0));
        let lp = app.read_parameter("lp", 1).unwrap();
        app.run_command("lp=1e39", false);
        assert_eq!(app.read_parameter("lp", 1).unwrap(), lp);

        let saved_parameters = root.path().join("saved.par");
        app.run_command(&format!("svp('{}')", saved_parameters.display()), false);
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        assert_eq!(
            fid::Parameters::open(&saved_parameters.join("procpar"))
                .unwrap()
                .number("nt"),
            Some(1.0)
        );
        assert!(!saved_parameters.join("fid").exists());
        assert_eq!(
            std::fs::read(saved_parameters.join("text")).unwrap(),
            b"Recalled notes\n"
        );

        let svf = root.path().join("preserved.fid");
        app.run_command(&format!("svf('{}')", svf.display()), false);
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        let merged = fid::Parameters::open(&svf.join("procpar")).unwrap();
        assert_eq!(merged.number("nt"), Some(8.0));
        assert_eq!(merged.number("sw"), Some(8012.82051282));
        assert_eq!(merged.number("lb"), Some(1.06));
        assert_eq!(merged.number("fn"), Some(131072.0));
        assert_eq!(merged.number("rp"), Some(52.0));
        for file in ["fid", "log", "sampling.sch"] {
            assert_eq!(
                std::fs::read(svf.join(file)).unwrap(),
                std::fs::read(acquired.join(file)).unwrap()
            );
        }
        assert_eq!(
            std::fs::read(svf.join("text")).unwrap(),
            b"Recalled notes\n"
        );

        let loaded = app.loaded.as_ref().unwrap();
        let expected = fid::Processing {
            params: merged,
            weighted: true,
            dc: None,
        }
        .transform(
            &loaded.fid,
            Some(65536),
            loaded.dataset.header.status & 0x80 != 0,
        )
        .unwrap();
        app.run_command("wft", false);
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        assert_eq!(
            app.loaded.as_ref().unwrap().spectrum.as_deref(),
            Some(expected.as_slice())
        );
        assert_eq!(app.read_parameter("nt", 1).unwrap(), Value::Real(8.0));
        assert_eq!(
            app.read_parameter("sw", 1).unwrap(),
            Value::Real(8012.82051282)
        );
        assert_eq!(app.read_parameter("lb", 1).unwrap(), Value::Real(1.06));
        assert_eq!(app.phase, 52.0);
        let synchronized =
            fid::Parameters::load_bytes(&app.inova_template.as_ref().unwrap().bytes).unwrap();
        assert_eq!(synchronized.number("tpwr"), Some(58.0));
        assert_eq!(synchronized.number("sw"), Some(8012.82051282));
        app.run_command("rp=1e39", false);
        app.run_command("wft", false);
        settle(&mut app, &ctx);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);
        assert_eq!(app.phase, zero_order_phase(1e39));
        app.run_command("rp=52", false);

        let invalid = root.path().join("invalid.fid");
        std::fs::create_dir(&invalid).unwrap();
        std::fs::copy(acquired.join("fid"), invalid.join("fid")).unwrap();
        std::fs::write(invalid.join("procpar"), b"incomplete parameter header").unwrap();
        app.run_command(&format!("rt('{}')", invalid.display()), false);
        settle(&mut app, &ctx);
        assert!(
            app.last_error
                .as_ref()
                .unwrap()
                .contains("Incomplete procpar header")
        );
        assert_eq!(
            app.current_procpar().unwrap(),
            recall.canonicalize().unwrap().join("procpar")
        );
        assert_eq!(app.loaded.as_ref().unwrap().fid.points, trace);

        let protected = root.path().join("confidential.REC/acqfil");
        let alias = root.path().join("alias.fid");
        std::fs::create_dir_all(&protected).unwrap();
        for name in ["fid", "procpar"] {
            std::fs::copy(acquired.join(name), protected.join(name)).unwrap();
        }
        std::os::unix::fs::symlink(&protected, &alias).unwrap();
        for name in [protected, alias] {
            app.run_command(&format!("rt('{}')", name.display()), false);
            settle(&mut app, &ctx);
            assert!(
                app.last_error
                    .as_deref()
                    .unwrap()
                    .contains("regulated record retrieval")
            );
            assert_eq!(app.loaded.as_ref().unwrap().fid.points, trace);
            assert_eq!(app.read_parameter("rp", 1).unwrap(), Value::Real(52.0));
        }

        let path = acquired.join("fid");
        let replacement = acquired.join("new-fid");
        std::fs::copy(&path, &replacement).unwrap();
        std::fs::rename(replacement, &path).unwrap();
        app.run_command("wft", false);
        settle(&mut app, &ctx);
        assert!(
            app.last_error
                .as_deref()
                .unwrap()
                .contains("VNMR data changed")
        );
        assert_eq!(app.loaded.as_ref().unwrap().fid.points, trace);
        let replaced = root.path().join("replaced.fid");
        app.run_command(&format!("svf('{}')", replaced.display()), false);
        settle(&mut app, &ctx);
        assert!(
            app.last_error
                .as_deref()
                .unwrap()
                .contains("VNMR data changed")
        );
        assert!(!replaced.exists());
    }
}
