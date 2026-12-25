use crate::{
    App,
    appdirs::AppDirs,
    magic::{self, Value},
    native::{self, Command},
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver, Sender, TryRecvError},
    thread,
};

enum Request {
    Read(String, usize),
    Assign(String, usize, Value),
    Call(String, Vec<Value>, usize),
}

pub(crate) type Reply = Sender<Result<Option<Vec<Value>>>>;

enum Event {
    Request(Request, Reply),
    Finished(Result<()>),
}

pub(crate) struct ScriptTask {
    incoming: Receiver<Event>,
    after_processing: Option<(Reply, Vec<Value>)>,
    libraries: AppDirs,
}

impl ScriptTask {
    pub fn start(line: &str, libraries: AppDirs, gui: eframe::egui::Context) -> Self {
        let source = line.to_owned();
        let directories = libraries.macro_directories();
        let (send, incoming) = mpsc::channel();
        thread::spawn(move || {
            let result = magic::run(
                &source,
                &directories,
                &mut Client(send.clone(), gui.clone()),
            );
            let _ = send.send(Event::Finished(result));
            gui.request_repaint();
        });
        Self {
            incoming,
            after_processing: None,
            libraries,
        }
    }
}

struct Client(Sender<Event>, eframe::egui::Context);

impl Client {
    fn send(&self, request: Request) -> Result<Option<Vec<Value>>> {
        let (send, receive) = mpsc::channel();
        self.0
            .send(Event::Request(request, send))
            .ok()
            .context("VNMR workspace closed")?;
        self.1.request_repaint();
        receive.recv().context("VNMR workspace closed")?
    }
}

impl magic::Host for Client {
    fn read(&mut self, name: &str, index: usize) -> Result<Value> {
        self.send(Request::Read(name.to_owned(), index))?
            .and_then(|values| values.into_iter().next())
            .context("Missing VNMR parameter")
    }

    fn assign(&mut self, name: &str, index: usize, value: Value) -> Result<()> {
        self.send(Request::Assign(name.to_owned(), index, value))?;
        Ok(())
    }

    fn call(
        &mut self,
        name: &str,
        arguments: &[Value],
        returns: usize,
    ) -> Result<Option<Vec<Value>>> {
        self.send(Request::Call(name.to_owned(), arguments.to_vec(), returns))
    }
}

fn format_message(pattern: &str, arguments: &[Value]) -> Result<String> {
    let mut message = String::new();
    let mut characters = pattern.chars();
    let mut values = arguments.iter();
    while let Some(character) = characters.next() {
        if character != '%' {
            message.push(character);
            continue;
        }
        match characters.next() {
            Some('%') => message.push('%'),
            Some('s') => {
                message.push_str(&values.next().context("Missing value for %s")?.display())
            }
            _ => bail!("Only %s and %% are implemented for write('error')"),
        }
    }
    ensure!(values.next().is_none(), "Too many values for write format");
    Ok(message)
}

impl App {
    pub(crate) fn poll_macro(&mut self) {
        let Some(mut task) = self.macro_task.take() else {
            return;
        };
        if self.processing() {
            self.macro_task = Some(task);
            return;
        }
        if let Some((sender, values)) = task.after_processing.take() {
            let result = self
                .last_error
                .as_ref()
                .map_or_else(|| Ok(Some(values)), |error| Err(anyhow::anyhow!("{error}")));
            let _ = sender.send(result);
        }
        match task.incoming.try_recv() {
            Ok(Event::Request(request, reply)) => {
                let result = match request {
                    Request::Read(name, index) => {
                        self.read_parameter(&name, index).map(|v| Some(vec![v]))
                    }
                    Request::Assign(name, index, value) => self
                        .assign_parameter(&name, index, value)
                        .map(|_| Some(Vec::new())),
                    Request::Call(name, args, wanted)
                        if matches!(name.as_str(), "readhw" | "sethw" | "eject" | "insert") =>
                    {
                        let script = Some((reply.clone(), wanted, name == "sethw"));
                        match crate::inova::control::Request::parse(&name, &args, wanted)
                            .and_then(|request| self.start_hardware(request, script))
                        {
                            Ok(()) => {
                                self.macro_task = Some(task);
                                return;
                            }
                            Err(error) if name == "sethw" && wanted == 1 => {
                                self.data_error(format!("{error:#}"));
                                Ok(Some(vec![Value::Real(0.0)]))
                            }
                            Err(error) => Err(error),
                        }
                    }
                    Request::Call(name, args, wanted) => {
                        self.invoke(&name, &args, wanted, &task.libraries)
                    }
                };
                if self.processing()
                    && let Ok(Some(values)) = result
                {
                    task.after_processing = Some((reply, values));
                } else {
                    let _ = reply.send(result);
                }
                self.macro_task = Some(task);
            }
            Ok(Event::Finished(Ok(()))) => {}
            Ok(Event::Finished(Err(error))) => self.data_error(format!("{error:#}")),
            Err(TryRecvError::Empty) => self.macro_task = Some(task),
            Err(TryRecvError::Disconnected) => {
                self.data_error("The VNMR macro worker stopped unexpectedly".into())
            }
        }
    }

    pub(crate) fn read_parameter(&self, name: &str, index: usize) -> Result<Value> {
        if index == 1 {
            let directory = match name {
                "systemdir" => Some(self.profile.runtime.clone()),
                "userdir" => self.user_directory.clone(),
                _ => None,
            };
            if let Some(directory) = directory {
                return Ok(Value::Text(directory.to_string_lossy().into_owned()));
            }
        }
        let params = self
            .current_parameters()
            .context("Open an experiment first")?;
        if index == 1 {
            if let Some(value) = self.recipe.get(name) {
                return Ok(value.clone());
            }
            if self.loaded.is_some() && self.inova_template.is_none() {
                let updated = match name {
                    "rp" => Some(self.phase as f64),
                    "lp" => Some(self.first_order_phase as f64),
                    "lb" => self.line_broadening,
                    "fn" => self.fourier_points.map(|p| (p * 2) as f64),
                    _ => None,
                };
                if let Some(value) = updated {
                    return Ok(Value::Real(value));
                }
            }
        }
        let value = params
            .values(name)
            .and_then(|values| values.get(index - 1))
            .with_context(|| format!("No {name}[{index}] in the current experiment"))?;
        if params.is_string(name) {
            Ok(Value::Text(value.clone()))
        } else {
            let value = value
                .parse::<f64>()
                .context("Invalid numeric VNMR parameter")?;
            ensure!(value.is_finite(), "Non-finite VNMR parameter");
            Ok(Value::Real(value))
        }
    }

    fn assign_parameter(&mut self, name: &str, index: usize, value: Value) -> Result<()> {
        ensure!(index == 1, "Indexed parameter assignment is pending");
        if self.profile.console.is_dds() && name == "Hseq" {
            let params = self
                .current_parameters()
                .context("Open a 400-MR solids experiment first")?;
            ensure!(
                matches!(
                    params.text("seqfil"),
                    Some(
                        "onepul"
                            | "onepuldpth"
                            | "ssecho1d"
                            | "hahnecho1d"
                            | "tancpx"
                            | "tancpxecho"
                            | "tancpxhahnecho"
                            | "exsy2d"
                    )
                ) && params.is_string(name)
                    && params.values(name).is_some_and(|values| values.len() == 1),
                "Hseq requires a native 400-MR solids decoupling sequence"
            );
            ensure!(
                matches!(value.text()?, "tppm" | "spinal"),
                "Use Hseq='tppm' or Hseq='spinal'"
            );
            self.recipe.insert(name.to_owned(), value);
            return Ok(());
        }
        if self.profile.console == crate::instrument::ConsoleFamily::Inova
            && crate::psg::editable_flag(name)
        {
            let params = self
                .current_parameters()
                .context("Open an INOVA COSY experiment first")?;
            ensure!(
                matches!(params.text("seqfil"), Some("COSY" | "cosy"))
                    && params.is_string(name)
                    && params.values(name).is_some_and(|values| values.len() == 1),
                "{name} must be a scalar text parameter in the INOVA COSY experiment"
            );
            crate::psg::validate_flag(name, value.text()?)?;
            self.recipe.insert(name.to_owned(), value);
            return Ok(());
        }
        let acquisition = match self.profile.console {
            crate::instrument::ConsoleFamily::Inova => crate::psg::editable_parameter(name),
            crate::instrument::ConsoleFamily::Mercury => {
                crate::psg::mercury_editable_parameter(name)
            }
            crate::instrument::ConsoleFamily::Mr | crate::instrument::ConsoleFamily::Ddr => {
                crate::ddr::editable_parameter(name)
            }
            _ => false,
        };
        if acquisition {
            let params = self
                .current_parameters()
                .context("Open an experiment first")?;
            ensure!(
                params.values(name).is_some_and(|values| values.len() == 1)
                    && !params.is_string(name),
                "{name} must be a scalar numeric parameter in this experiment"
            );
            ensure!(
                value.real()?.is_finite(),
                "Expected a finite acquisition value"
            );
            self.recipe.insert(name.to_owned(), value);
            return Ok(());
        }
        ensure!(
            self.current_parameters().is_some(),
            "Open an experiment first"
        );
        match name {
            "rp" | "lp" | "lb" | "fn" => {
                let command = native::parse(&format!("{name}={}", value.real()?))?;
                self.execute_command(command)?;
            }
            "proc" | "proc1" => {
                let method = value.text()?;
                ensure!(
                    method == "ft" || method == "lp",
                    "Expected a Fourier or linear prediction method"
                );
                self.recipe.insert(name.to_owned(), value);
            }
            "lpalg" | "lpalg1" => {
                ensure!(
                    matches!(value.text()?, "lpfft" | "lparfft"),
                    "Expected lpfft or lparfft"
                );
                self.recipe.insert(name.to_owned(), value);
            }
            "lpopt" | "lpopt1" => {
                ensure!(
                    matches!(value.text()?, "f" | "b"),
                    "Expected f or b for linear prediction direction"
                );
                self.recipe.insert(name.to_owned(), value);
            }
            "lpfilt" | "lpnupts" | "strtlp" | "strtext" | "lpext" | "lpfilt1" | "lpnupts1"
            | "strtlp1" | "strtext1" | "lpext1" => {
                let number = value.real()?;
                ensure!(
                    number.is_finite() && number >= 1.0,
                    "Expected a positive linear prediction point count or index"
                );
                self.recipe.insert(name.to_owned(), value);
            }
            "dc1d" => {
                ensure!(
                    matches!(value.text()?, "y" | "n"),
                    "Use dc1d='y' or dc1d='n'"
                );
                self.recipe.insert(name.to_owned(), value);
            }
            "lsfid" | "lsfid1" => {
                let shift = value.real()?;
                ensure!(
                    shift.is_finite() && shift.fract() == 0.0,
                    "Use an integral complex-point shift"
                );
                self.recipe.insert(name.to_owned(), value);
            }
            "axis" => {
                ensure!(
                    value
                        .text()?
                        .bytes()
                        .all(|byte| byte == b' ' || byte.is_ascii_graphic()),
                    "Use printable VNMR axis codes"
                );
                self.recipe.insert(name.to_owned(), value);
            }
            "scalesw" | "scalesw1" | "downsamp" => {
                ensure!(
                    value.real()?.is_finite(),
                    "Expected a finite frequency-axis scale"
                );
                self.recipe.insert(name.to_owned(), value);
                self.recipe_active.insert(name.to_owned(), true);
            }
            "rp1" | "lp1" | "lb1" | "gf" | "gf1" | "gfs" | "gfs1" | "fpmult" | "fpmult1"
            | "daslp" | "rfl" | "rfp" | "rfl1" | "rfp1" | "phfid" | "phfid1" | "lsfrq"
            | "lsfrq1" => {
                ensure!(
                    value.real()?.is_finite(),
                    "Expected a finite processing value"
                );
                self.recipe.insert(name.to_owned(), value);
            }
            "fn1" => {
                native::parse(&format!("fn={}", value.real()?))?;
                self.recipe.insert(name.to_owned(), value);
            }
            _ => bail!("Assignment for {name} is pending"),
        }
        Ok(())
    }

    fn exists(&mut self, args: &[Value], wanted: usize, libraries: &AppDirs) -> Result<Vec<Value>> {
        let [entry, kind, options @ ..] = args else {
            bail!("exists requires a name and type");
        };
        let entry = entry.text()?;
        let kind = kind.text()?;
        ensure!(options.len() <= 1, "exists accepts one optional argument");
        let option = options.first().map(Value::text).transpose()?;
        let mut found = if kind == "parameter" {
            let exists = match option.unwrap_or("current") {
                "current" => {
                    self.recipe.contains_key(entry)
                        || self
                            .current_parameters()
                            .is_some_and(|params| params.values(entry).is_some())
                }
                "processed" => self
                    .loaded
                    .as_ref()
                    .is_some_and(|view| view.dataset.params.values(entry).is_some()),
                "global" if entry == "systemdir" => true,
                "global" if entry == "userdir" => self.user_directory.is_some(),
                "global" => self
                    .profile
                    .vnmr_globals_file()
                    .ok()
                    .filter(|path| path.is_file())
                    .map(|path| crate::fid::Parameters::open(&path))
                    .transpose()?
                    .is_some_and(|params| params.values(entry).is_some()),
                tree => bail!("exists parameter tree {tree} is pending"),
            };
            vec![Value::Real(f64::from(exists))]
        } else {
            ensure!(
                matches!(kind, "file" | "directory" | "parlib" | "maclib" | "psglib"),
                "exists type {kind} is pending"
            );
            libraries.exists(entry, kind, option)
        };
        let matches = found[0].real()? > 0.0;
        if wanted == 0 {
            let message = match (kind, matches) {
                ("directory", true) => format!("{entry} is a directory"),
                ("directory", false) => format!("{entry} is not a directory"),
                ("file", false) if option.is_some_and(|mode| mode.contains(['r', 'w', 'x'])) => {
                    format!(
                        "file {entry} does not exist or does not have permission {}",
                        option.unwrap()
                    )
                }
                ("parlib", true) => format!("parlib {} does exist", found[1].text()?),
                ("maclib", true) => format!("maclib file {entry} does exist"),
                ("maclib", false) => format!("maclib file {entry} does not exist"),
                ("psglib", true) => format!("pulse sequence {entry} does exist"),
                ("psglib", false) => format!("pulse sequence {entry} does not exist"),
                (_, true) => format!("{kind} {entry} does exist"),
                (_, false) => format!("{kind} {entry} does not exist"),
            };
            self.append_transcript(&message);
        } else if !matches
            && kind == "maclib"
            && let Some(fallback) = option
        {
            found[0] = Value::Text(fallback.into());
        }
        Ok(found)
    }

    fn invoke(
        &mut self,
        name: &str,
        args: &[Value],
        wanted: usize,
        libraries: &AppDirs,
    ) -> Result<Option<Vec<Value>>> {
        let one = || {
            ensure!(args.len() == 1, "{name} expects one argument");
            Ok::<_, anyhow::Error>(&args[0])
        };
        let command = match name {
            "go" if !args.is_empty() => Command::Go(Some(PathBuf::from(one()?.text()?))),
            "aa" => {
                ensure!(args.is_empty(), "aa takes no arguments in the native path");
                self.abort_acquisition()?;
                return Ok(Some(Vec::new()));
            }
            "rotate" if !args.is_empty() => native::rotation(Some(one()?.real()?))?,
            "dc2d" => native::drift(one()?.text()?)?,
            "dc" if !args.is_empty() => {
                let points = one()?.real()?;
                ensure!(points.is_finite(), "Choose a finite drift window size");
                Command::FitBaseline((points >= 1.0).then_some(points as usize))
            }
            "ft" | "wft" => native::fourier(name, args)?,
            "ft2d" | "wft2d" | "ft2da" | "wft2da" => native::two_d(name, args)?,
            "rt" | "RT" | "rtp" | "RTP" => native::retrieve(name, args)?,
            "svf" | "SVF" | "svp" | "SVP" => {
                ensure!(wanted <= 1, "{name} returns one archive name");
                let kind = if matches!(name, "svf" | "SVF") {
                    crate::archive::Kind::Fid
                } else {
                    crate::archive::Kind::Parameters
                };
                let saved = self.save_archive(kind, native::save(name, args)?)?;
                if let Some(path) = &saved {
                    self.notice = Some(format!("Saving {} to {}…", kind.label(), path.display()));
                }
                return Ok(Some(if wanted == 1 {
                    vec![Value::Text(saved.map_or_else(String::new, |path| {
                        path.to_string_lossy().into_owned()
                    }))]
                } else {
                    Vec::new()
                }));
            }
            "rtv" => {
                return crate::archive::read_values(
                    self.current_procpar().as_deref(),
                    args,
                    wanted,
                )
                .map(Some);
            }
            "select" => {
                let index = one()?.real()?;
                let view = self.loaded.as_ref().context("Open an experiment first")?;
                ensure!(
                    index.fract() == 0.0
                        && index >= 1.0
                        && index <= view.dataset.header.trace_count() as f64,
                    "Trace is out of range"
                );
                let path = view.dataset.data_path.clone();
                self.load_view(
                    path,
                    index as u64 - 1,
                    self.fourier_points.filter(|n| *n > 0),
                    None,
                    false,
                    false,
                );
                return Ok(Some(Vec::new()));
            }
            "echo" => {
                ensure!(wanted == 0, "echo has no return values");
                let text = args
                    .iter()
                    .map(Value::display)
                    .collect::<Vec<_>>()
                    .join(" ");
                self.append_transcript(&text);
                self.notice = Some(text);
                return Ok(Some(Vec::new()));
            }
            "write" => {
                let [target, pattern, arguments @ ..] = args else {
                    bail!("write requires a display target and format");
                };
                ensure!(
                    wanted == 0 && target.text()? == "error",
                    "Only write('error', ...) is implemented"
                );
                let message = format_message(pattern.text()?, arguments)?;
                self.append_transcript(&message);
                self.notice = Some(message);
                return Ok(Some(Vec::new()));
            }
            "exists" => return self.exists(args, wanted, libraries).map(Some),
            "size" | "on" | "off" => {
                let key = one()?.text()?;
                let params = self
                    .current_parameters()
                    .context("Open an experiment first")?;
                let exists = params.values(key).is_some() || self.recipe.contains_key(key);
                let result = match name {
                    "size" => params.values(key).context("Unknown VNMR parameter")?.len() as f64,
                    "on" | "off" if wanted == 0 => {
                        ensure!(
                            exists
                                && matches!(
                                    key,
                                    "lb" | "lb1"
                                        | "gf"
                                        | "gf1"
                                        | "gfs"
                                        | "gfs1"
                                        | "fpmult"
                                        | "fpmult1"
                                        | "fn"
                                        | "fn1"
                                        | "scalesw"
                                        | "scalesw1"
                                        | "downsamp"
                                ),
                            "Changing the active state of {key} is pending"
                        );
                        self.recipe_active.insert(key.to_owned(), name == "on");
                        return Ok(Some(Vec::new()));
                    }
                    "on" | "off" if !exists => -1.0,
                    "on" | "off" => {
                        let active = self
                            .recipe_active
                            .get(key)
                            .copied()
                            .unwrap_or(params.is_active(key) || self.recipe.contains_key(key));
                        f64::from(active == (name == "on"))
                    }
                    _ => unreachable!(),
                };
                return Ok(Some(vec![Value::Real(result)]));
            }
            "getdim" => {
                ensure!(args.is_empty(), "getdim takes no arguments");
                let params = &self
                    .loaded
                    .as_ref()
                    .context("Open an experiment first")?
                    .dataset
                    .params;
                let dimensions = if params.number("ni2").is_some_and(|n| n > 1.0) {
                    3.0
                } else if params.number("ni").is_some_and(|n| n > 1.0) {
                    2.0
                } else {
                    1.0
                };
                if wanted == 0 {
                    self.notice = Some(format!("{dimensions}D experiment"));
                }
                return Ok(Some(vec![Value::Real(dimensions)]));
            }
            "format" => {
                ensure!(args.len() == 2, "Expected format(value, option)");
                let value = args[0].display();
                let formatted = match args[1].text()? {
                    "lower" => value.to_lowercase(),
                    "upper" => value.to_uppercase(),
                    _ => bail!("Only format's lower and upper options are implemented"),
                };
                return Ok(Some(vec![Value::Text(formatted)]));
            }
            _ => match native::parse(name) {
                Ok(command) => {
                    ensure!(args.is_empty(), "{name} does not yet support arguments");
                    command
                }
                Err(_) => return Ok(None),
            },
        };
        ensure!(wanted == 0, "{name} does not provide return values");
        let output = self.execute_command(command)?;
        if !output.is_empty() {
            self.notice = Some(output);
        }
        Ok(Some(Vec::new()))
    }
}
