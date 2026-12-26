use crate::{
    App,
    appdirs::AppDirs,
    fid::{EditedRecord, ImportMode, Parameters, RecordEdit},
    magic::{self, ReturnSlots, SavedArray, Value},
    native::{self, Command},
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    borrow::Cow,
    collections::BTreeMap,
    path::PathBuf,
    sync::mpsc::{self, Receiver, Sender, TryRecvError},
    thread,
};

enum Request {
    Read(String, usize),
    Assign(String, usize, Value),
    Call(String, Vec<Value>, usize),
}

pub(crate) type Reply = Sender<Result<Option<ReturnSlots>>>;

enum Event {
    Request(Request, Reply),
    ReadSavedArray(String, String, bool, Sender<Result<SavedArray>>),
    Finished(Result<()>),
}

pub(crate) struct ScriptTask {
    incoming: Receiver<Event>,
    after_processing: Option<(Reply, ReturnSlots)>,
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
    fn send(&self, request: Request) -> Result<Option<ReturnSlots>> {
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
            .and_then(|values| values.into_iter().next().flatten())
            .context("Missing VNMR parameter")
    }

    fn assign(&mut self, name: &str, index: usize, value: Value) -> Result<()> {
        self.send(Request::Assign(name.to_owned(), index, value))?;
        Ok(())
    }

    fn read_saved_array(
        &mut self,
        path: &str,
        parameter: &str,
        noabort: bool,
    ) -> Result<SavedArray> {
        let (answer, result) = mpsc::channel();
        self.0
            .send(Event::ReadSavedArray(
                path.to_owned(),
                parameter.to_owned(),
                noabort,
                answer,
            ))
            .ok()
            .context("VNMR workspace closed")?;
        self.1.request_repaint();
        result.recv().context("VNMR workspace closed")?
    }

    fn call(
        &mut self,
        name: &str,
        arguments: &[Value],
        returns: usize,
    ) -> Result<Option<ReturnSlots>> {
        self.send(Request::Call(name.to_owned(), arguments.to_vec(), returns))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ParameterTree {
    Current,
    Processed,
    Global,
    SystemGlobal,
    User,
    Temporary,
}

impl ParameterTree {
    fn parse(name: &str) -> Result<Self> {
        match name {
            "current" => Ok(Self::Current),
            "processed" => Ok(Self::Processed),
            "global" => Ok(Self::Global),
            "systemglobal" => Ok(Self::SystemGlobal),
            "usertree" => Ok(Self::User),
            "temporary" => Ok(Self::Temporary),
            _ => bail!("Unknown VNMR parameter tree {name:?}"),
        }
    }
}

fn parameter_group(name: &str) -> Option<u8> {
    match name {
        "all" => Some(0),
        "sample" => Some(1),
        "acquisition" => Some(2),
        "processing" => Some(3),
        "display" => Some(4),
        "spin" => Some(5),
        _ => None,
    }
}

enum ParameterQuery {
    Element(i32),
    Size,
}

impl ParameterQuery {
    fn parse(argument: &str) -> Option<Self> {
        if argument == "size" {
            return Some(Self::Size);
        }
        let number = argument.trim_ascii().parse::<f64>().ok()?;
        number.is_finite().then_some(Self::Element(number as i32))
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
            Some('d') => {
                let value = values.next().context("Missing value for %d")?.display();
                let number = value
                    .parse::<f64>()
                    .context("Expected a real value for %d")?
                    .trunc();
                ensure!(
                    (f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&number),
                    "The %d value exceeds the VNMR integer range"
                );
                message.push_str(&(number as i32).to_string());
            }
            Some('g') => {
                let value = values.next().context("Missing value for %g")?.display();
                let number = value
                    .parse::<f64>()
                    .context("Expected a real value for %g")?;
                ensure!(number.is_finite(), "Expected a finite value for %g");
                let mut buffer = [0; 48];
                // MAGICAL uses printf's default six significant digits for %g.
                let size = unsafe {
                    libc::snprintf(
                        buffer.as_mut_ptr().cast(),
                        buffer.len(),
                        c"%g".as_ptr(),
                        number,
                    )
                };
                ensure!(
                    size >= 0 && (size as usize) < buffer.len(),
                    "Cannot format the %g value"
                );
                message.push_str(std::str::from_utf8(&buffer[..size as usize])?);
            }
            _ => bail!("Supported write formats are %s, %d, %g and %%"),
        }
    }
    ensure!(values.next().is_none(), "Too many values for write format");
    Ok(message)
}

impl App {
    fn macro_go_reply(&mut self, reply: Reply, values: Option<ReturnSlots>) {
        if let Some(origin) = &mut self.psg_current_origin {
            origin.macro_reply = Some((reply, values));
        } else {
            let _ = reply.send(Ok(values));
        }
    }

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
                    Request::Read(name, index) => self
                        .read_parameter(&name, index)
                        .map(|v| Some(vec![Some(v)])),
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
                                Ok(Some(vec![Some(Value::Real(0.0))]))
                            }
                            Err(error) => Err(error),
                        }
                    }
                    Request::Call(name, args, wanted) if name == "go" && args.is_empty() => {
                        match self.invoke(&name, &args, wanted, &task.libraries) {
                            Ok(values) => {
                                self.macro_go_reply(reply, values.map(magic::filled_slots));
                                self.macro_task = Some(task);
                                return;
                            }
                            Err(error) => Err(error),
                        }
                    }
                    Request::Call(name, args, wanted) if name == "groupcopy" => {
                        self.groupcopy(&args).map(|()| Some(vec![None; wanted]))
                    }
                    Request::Call(name, args, wanted) if name == "paramcopy" => {
                        self.paramcopy(&args, wanted).map(Some)
                    }
                    Request::Call(name, args, wanted) if name == "getvalue" => {
                        self.getvalue(&args, wanted).map(Some)
                    }
                    Request::Call(name, args, wanted) => self
                        .invoke(&name, &args, wanted, &task.libraries)
                        .map(|values| values.map(magic::filled_slots)),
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
            Ok(Event::ReadSavedArray(path, parameter, noabort, reply)) => {
                let result = crate::archive::read_saved_array(
                    self.current_procpar().as_deref(),
                    &path,
                    &parameter,
                    noabort,
                );
                let _ = reply.send(result);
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

    pub(super) fn current_parameter_records(&self) -> Result<(Vec<u8>, String)> {
        let (original, notes) = if let Some(current) = &self.inova_template {
            (current.bytes.clone(), current.notes.clone())
        } else {
            let loaded = self
                .loaded
                .as_ref()
                .context("Open a VNMR experiment first")?;
            let bytes = loaded
                .dataset
                .parameter_bytes
                .clone()
                .context("The open experiment has no saved parameters")?;
            (bytes, loaded.notes.clone())
        };
        let mut values = self.recipe.clone();
        let mut activation = self.recipe_active.clone();
        if self.inova_template.is_none()
            && let Some(view) = &self.loaded
        {
            let saved = &view.dataset.params;
            let changed_phase = |name, value| {
                saved
                    .number(name)
                    .is_some_and(|prior| prior as f32 != value)
                    .then_some(f64::from(value))
            };
            for (name, live) in [
                ("rp", changed_phase("rp", self.phase)),
                ("lp", changed_phase("lp", self.first_order_phase)),
                ("lb", self.line_broadening),
                ("fn", self.fourier_points.map(|points| (points * 2) as f64)),
            ] {
                if let Some(live) = live
                    && !values.contains_key(name)
                {
                    values.insert(name.to_owned(), Value::Real(live));
                    activation
                        .entry(name.to_owned())
                        .or_insert_with(|| saved.is_active(name));
                }
            }
        }
        let base =
            crate::fid::edit_archive_parameters(original.to_vec(), &values, &activation, false)?;
        Ok((base, notes))
    }

    pub(super) fn apply_current_parameter_records(
        &mut self,
        path: PathBuf,
        bytes: Vec<u8>,
        notes: String,
        names: Vec<String>,
    ) -> Result<()> {
        let selected = super::RecalledParameters::from_bytes(path, bytes, notes)?;
        if self.inova_template.is_none() {
            for key in ["rp", "lp", "lb", "fn"] {
                if !names.iter().any(|name| name == key)
                    && !self.recipe.contains_key(key)
                    && self
                        .current_parameters()
                        .is_some_and(|params| params.values(key).is_some())
                    && let Ok(value) = self.read_parameter(key, 1)
                {
                    let active = self
                        .current_parameters()
                        .is_some_and(|parameters| parameters.is_active(key));
                    self.recipe.insert(key.to_owned(), value);
                    self.recipe_active.entry(key.to_owned()).or_insert(active);
                }
            }
        }
        let refresh = names
            .iter()
            .any(|key| matches!(key.as_str(), "rp" | "lp" | "lvl" | "tlt"));
        for key in names {
            self.recipe.remove(&key);
            self.recipe_active.remove(&key);
            match key.as_str() {
                "rp" => self.phase = selected.parameters.number("rp").unwrap_or_default() as f32,
                "lp" => {
                    self.first_order_phase =
                        selected.parameters.number("lp").unwrap_or_default() as f32
                }
                "lb" => self.line_broadening = None,
                "fn" => self.fourier_points = None,
                _ => {}
            }
        }
        self.inova_template = Some(selected);
        self.compiled_program = None;
        if refresh {
            self.build_plot();
        }
        Ok(())
    }

    fn copy_saved_parameters(&mut self, args: &[Value]) -> Result<()> {
        let path = self
            .current_procpar()
            .context("Open a VNMR experiment first")?;
        let (incoming, names, missing) = crate::archive::copy_parameters(Some(&path), args)?;
        if !names.is_empty() {
            let (base, notes) = self.current_parameter_records()?;
            let bytes = crate::fid::overlay_archive_records(&base, &incoming, |key, _| {
                names.iter().any(|name| name == key)
            })?;
            self.apply_current_parameter_records(path, bytes, notes, names)?;
        }
        if let Some(name) = missing {
            bail!("rtv: cannot retrieve variable {name}");
        }
        Ok(())
    }

    fn read_parameter_file(&mut self, args: &[Value]) -> Result<()> {
        let [source, options @ ..] = args else {
            bail!("Use fread('path','current')");
        };
        ensure!(options.len() <= 3, "fread accepts at most four arguments");
        let tree = ParameterTree::parse(
            options
                .first()
                .map(Value::text)
                .transpose()?
                .unwrap_or("current"),
        )?;
        ensure!(
            matches!(tree, ParameterTree::Current | ParameterTree::User),
            "fread currently supports CURRENT and USERTREE"
        );
        let source = source.text()?;
        if source.is_empty() && tree == ParameterTree::User && options.len() == 1 {
            self.user_parameters = None;
            return Ok(());
        }
        ensure!(!source.is_empty(), "Provide a VNMR parameter file to fread");
        let mut group = None;
        let mut mode = ImportMode::Merge;
        for option in options.iter().skip(1) {
            let flag = option.text()?;
            let selection = match flag {
                "reset" => Some(ImportMode::Reset),
                "value" => Some(ImportMode::Values),
                "newonly" => Some(ImportMode::NewOnly),
                _ => None,
            };
            if let Some(selection) = selection {
                ensure!(
                    mode == ImportMode::Merge || mode == selection,
                    "fread reset, value and newonly are mutually exclusive"
                );
                mode = selection;
            } else {
                group = Some(
                    parameter_group(flag)
                        .with_context(|| format!("fread: illegal argument {flag}"))?,
                );
            }
        }
        let path = PathBuf::from(source);
        let incoming = crate::archive::read_parameter_file(&path)?;
        if tree == ParameterTree::User {
            let base = self
                .user_parameters
                .as_ref()
                .map_or(&[][..], |tree| &tree.bytes);
            let (bytes, _) = crate::fid::import_archive_records(base, &incoming, mode, group)?;
            self.user_parameters = Some(super::RecalledParameters::from_bytes(
                path,
                bytes,
                String::new(),
            )?);
        } else {
            let current = self.current_procpar().unwrap_or(path);
            let (base, notes) = if self.inova_template.is_some() || self.loaded.is_some() {
                self.current_parameter_records()?
            } else {
                (Vec::new(), String::new())
            };
            let (bytes, names) = crate::fid::import_archive_records(&base, &incoming, mode, group)?;
            if !names.is_empty() {
                self.apply_current_parameter_records(current, bytes, notes, names)?;
            }
        }
        Ok(())
    }

    fn tree_records(&self, tree: ParameterTree) -> Result<Vec<u8>> {
        match tree {
            ParameterTree::Current => {
                if self.current_procpar().is_some() {
                    self.current_parameter_records().map(|(bytes, _)| bytes)
                } else {
                    Ok(Vec::new())
                }
            }
            ParameterTree::Processed => Ok(self
                .processed_parameter_bytes()
                .unwrap_or_default()
                .to_vec()),
            ParameterTree::Temporary => Ok(self
                .temporary_parameters
                .as_ref()
                .map(|tree| tree.bytes.to_vec())
                .unwrap_or_default()),
            ParameterTree::User => Ok(self
                .user_parameters
                .as_ref()
                .map(|tree| tree.bytes.to_vec())
                .unwrap_or_default()),
            ParameterTree::Global => Parameters::read_bytes(&self.profile.vnmr_globals_file()?),
            ParameterTree::SystemGlobal => {
                Parameters::read_bytes(&self.profile.runtime.join("conpar"))
            }
        }
    }

    fn groupcopy(&mut self, arguments: &[Value]) -> Result<()> {
        let [source, destination, group @ ..] = arguments else {
            bail!("Use groupcopy(fromtree, totree[, group])");
        };
        ensure!(group.len() <= 1, "Use groupcopy(fromtree, totree[, group])");
        let source = ParameterTree::parse(source.text()?)?;
        let destination = ParameterTree::parse(destination.text()?)?;
        ensure!(
            source != destination,
            "groupcopy cannot copy to the same tree"
        );
        ensure!(
            !matches!(
                destination,
                ParameterTree::Global | ParameterTree::SystemGlobal
            ),
            "groupcopy to GLOBAL and SYSTEMGLOBAL is pending"
        );
        let incoming = self.tree_records(source)?;
        let base = self.tree_records(destination)?;
        let (bytes, names) = if let Some(group) = group.first() {
            let group = group.text()?;
            let group = parameter_group(group)
                .with_context(|| format!("groupcopy: {group:?} is an invalid group"))?;
            let patch = crate::fid::import_archive_records(
                &base,
                &incoming,
                ImportMode::Merge,
                Some(group),
            )?;
            if patch.1.is_empty() {
                return Ok(());
            }
            patch
        } else {
            let outgoing = Parameters::load_bytes(&base)?;
            let received = Parameters::load_bytes(&incoming)?;
            let mut names: std::collections::BTreeSet<_> = outgoing
                .iter()
                .chain(received.iter())
                .map(|(name, _)| name.to_owned())
                .collect();
            if destination == ParameterTree::Current {
                names.extend(self.recipe.keys().chain(self.recipe_active.keys()).cloned());
            }
            (incoming, names.into_iter().collect())
        };
        self.install_copied_tree(destination, bytes, names)
    }

    fn paramcopy(&mut self, arguments: &[Value], wanted: usize) -> Result<ReturnSlots> {
        let [from, to, trees @ ..] = arguments else {
            bail!("Use paramcopy(fromVar, toVar[, fromTree[, toTree]])");
        };
        ensure!(
            trees.len() <= 2,
            "Use paramcopy(fromVar, toVar[, fromTree[, toTree]])"
        );
        let tree = |index: usize| -> Result<ParameterTree> {
            trees
                .get(index)
                .map_or(Ok(ParameterTree::Current), |value| {
                    ParameterTree::parse(value.text()?)
                })
        };
        let from = from.text()?;
        let to = to.text()?;
        let source = tree(0)?;
        let destination = tree(1)?;
        ensure!(
            !matches!(
                destination,
                ParameterTree::Global | ParameterTree::SystemGlobal
            ),
            "paramcopy to GLOBAL and SYSTEMGLOBAL is pending"
        );
        let incoming = self.tree_records(source)?;
        let base = self.tree_records(destination)?;
        let copied = crate::fid::copy_archive_record(&base, &incoming, from, to)?;
        let mut returns = vec![None; wanted];
        if let Some(bytes) = copied {
            if source != destination || from != to {
                self.install_copied_tree(destination, bytes, vec![to.to_owned()])?;
            }
            if let Some(first) = returns.first_mut() {
                *first = Some(Value::Real(1.0));
            }
        } else if let Some(first) = returns.first_mut() {
            *first = Some(Value::Real(0.0));
        } else {
            bail!("paramcopy: parameter {from:?} does not exist");
        }
        Ok(returns)
    }

    fn install_copied_tree(
        &mut self,
        destination: ParameterTree,
        bytes: Vec<u8>,
        names: Vec<String>,
    ) -> Result<()> {
        match destination {
            ParameterTree::Current => {
                let path = self
                    .current_procpar()
                    .context("Open a VNMR experiment first")?;
                let (_, notes) = self
                    .current_parameter_snapshot()
                    .context("Open a VNMR parameter set first")?;
                self.apply_current_parameter_records(path, bytes, notes.to_owned(), names)?;
            }
            ParameterTree::Processed => {
                self.processed_parameters = Some(super::ParameterRecords::load(bytes)?);
            }
            ParameterTree::Temporary => {
                self.temporary_parameters = Some(super::ParameterRecords::load(bytes)?);
            }
            ParameterTree::User => {
                let path = self
                    .user_parameters
                    .as_ref()
                    .map(|tree| tree.path.clone())
                    .or_else(|| self.current_procpar())
                    .unwrap_or_default();
                self.user_parameters = Some(super::RecalledParameters::from_bytes(
                    path,
                    bytes,
                    String::new(),
                )?);
            }
            ParameterTree::Global | ParameterTree::SystemGlobal => {
                unreachable!("Validated parameter-copy destination")
            }
        }
        Ok(())
    }

    fn import_locked_parameters(&mut self, args: &[Value]) -> Result<()> {
        let [source, options @ ..] = args else {
            bail!("Use rtx('path','current','keep','noclear')");
        };
        ensure!(options.len() <= 3, "rtx accepts at most four arguments");
        let tree = options
            .first()
            .map(Value::text)
            .transpose()?
            .unwrap_or("current");
        ensure!(
            tree == "current",
            "rtx currently supports the CURRENT parameter tree"
        );
        let replace_unlocked = options.get(1).is_some_and(|value| value.display() == "rt");
        let clear_lock = options
            .get(2)
            .is_none_or(|value| value.display() != "noclear");
        let source = std::path::Path::new(source.text()?);
        ensure!(
            !source.as_os_str().is_empty(),
            "Provide a VNMR parameter file to rtx"
        );
        let incoming = crate::archive::locked_template(source)?;
        let path = self
            .current_procpar()
            .context("Open a VNMR experiment first")?;
        let (base, notes) = self.current_parameter_records()?;
        let (bytes, changed) = crate::fid::merge_locked_archive_records(
            &base,
            &incoming,
            replace_unlocked,
            clear_lock,
        )?;
        if !changed.is_empty() {
            self.apply_current_parameter_records(path, bytes, notes, changed)?;
        }
        Ok(())
    }

    fn editable_parameter_records(
        &self,
        tree: ParameterTree,
    ) -> Result<(PathBuf, Vec<u8>, String)> {
        match tree {
            ParameterTree::Current => {
                let path = self
                    .current_procpar()
                    .context("Open a VNMR experiment first")?;
                let (records, notes) = self.current_parameter_records()?;
                Ok((path, records, notes))
            }
            ParameterTree::User => Ok(self.user_parameters.as_ref().map_or_else(
                || (PathBuf::from("usertree"), Vec::new(), String::new()),
                |tree| (tree.path.clone(), tree.bytes.to_vec(), tree.notes.clone()),
            )),
            _ => bail!("Parameter editing currently supports CURRENT and USERTREE"),
        }
    }

    fn install_edited_records(
        &mut self,
        tree: ParameterTree,
        path: PathBuf,
        records: Vec<u8>,
        notes: String,
        changed: Vec<String>,
    ) -> Result<()> {
        if tree == ParameterTree::Current {
            self.apply_current_parameter_records(path, records, notes, changed)
        } else {
            self.user_parameters =
                Some(super::RecalledParameters::from_bytes(path, records, notes)?);
            Ok(())
        }
    }

    fn edit_parameter_command(
        &mut self,
        command: &str,
        args: &[Value],
        wanted: usize,
    ) -> Result<Vec<Value>> {
        let [name, arguments @ ..] = args else {
            bail!("{command} requires a parameter name");
        };
        let name = name.text()?;
        let target = |argument: Option<&Value>| {
            ParameterTree::parse(argument.map(Value::text).transpose()?.unwrap_or("current"))
        };
        let index = |value: &Value| -> Result<usize> {
            let value = value
                .display()
                .trim_ascii()
                .parse::<f64>()
                .context("Expected a parameter index")?;
            ensure!(
                (0.0..=1_000_000.0).contains(&value),
                "Invalid VNMR parameter index"
            );
            Ok(value as usize)
        };
        let (tree, edit) = match (command, arguments) {
            ("create", []) => (
                ParameterTree::Current,
                RecordEdit::Create {
                    kind: "real",
                    initial: None,
                },
            ),
            ("create", [kind]) => (
                ParameterTree::Current,
                RecordEdit::Create {
                    kind: kind.text()?,
                    initial: None,
                },
            ),
            ("create", [kind, tree]) => (
                target(Some(tree))?,
                RecordEdit::Create {
                    kind: kind.text()?,
                    initial: None,
                },
            ),
            ("create", [kind, tree, value]) => (
                target(Some(tree))?,
                RecordEdit::Create {
                    kind: kind.text()?,
                    initial: Some(value),
                },
            ),
            ("destroy", []) => (ParameterTree::Current, RecordEdit::Destroy { index: 0 }),
            ("destroy", [tree]) => (target(Some(tree))?, RecordEdit::Destroy { index: 0 }),
            ("destroy", [tree, item]) => (
                target(Some(tree))?,
                RecordEdit::Destroy {
                    index: index(item)?.max(1),
                },
            ),
            ("setlimit", [max, min, step, optional @ ..]) if optional.len() <= 1 => {
                let values = [max, min, step].map(|value| value.display().parse::<f64>());
                let [max, min, step] = values;
                (
                    target(optional.first())?,
                    RecordEdit::SetLimits {
                        values: [max?, min?, step?],
                        indexed: false,
                    },
                )
            }
            ("setlimit", [number, optional @ ..]) if optional.len() <= 1 => {
                let index = number.display().parse::<f64>()?.round();
                let system = self.system_parameter_table()?;
                let size = system
                    .as_ref()
                    .and_then(|table| table.values("parmax"))
                    .map_or(1, <[_]>::len);
                ensure!(
                    (1.0..=size as f64).contains(&index),
                    "VNMR limit index must be in 1..={size}"
                );
                (
                    target(optional.first())?,
                    RecordEdit::SetLimits {
                        values: [index; 3],
                        indexed: true,
                    },
                )
            }
            ("setenumeral", [operation, items @ ..]) => {
                let (count, append) = if matches!(operation, Value::Text(text) if text == "add") {
                    (1, true)
                } else {
                    (index(operation)?, false)
                };
                ensure!(
                    (count..=count + 1).contains(&items.len()),
                    "Wrong enumeral count for {name}"
                );
                (
                    target(items.get(count))?,
                    RecordEdit::SetEnumerals {
                        values: &items[..count],
                        append,
                    },
                )
            }
            ("setgroup", [group, optional @ ..]) if optional.len() <= 1 => {
                let group = match group.text()? {
                    "all" => 0,
                    "sample" => 1,
                    "acquisition" => 2,
                    "processing" => 3,
                    "display" => 4,
                    "spin" => 5,
                    group => bail!("Unknown VNMR parameter group {group:?}"),
                };
                (target(optional.first())?, RecordEdit::SetGroup(group))
            }
            ("setvalue", [value]) => (
                ParameterTree::Current,
                RecordEdit::SetValue { index: 1, value },
            ),
            ("setvalue", [value, option]) => {
                if let Ok(position) = index(option) {
                    (
                        ParameterTree::Current,
                        RecordEdit::SetValue {
                            index: position,
                            value,
                        },
                    )
                } else {
                    (
                        target(Some(option))?,
                        RecordEdit::SetValue { index: 1, value },
                    )
                }
            }
            ("setvalue", [value, position, tree]) => (
                target(Some(tree))?,
                RecordEdit::SetValue {
                    index: index(position)?,
                    value,
                },
            ),
            _ => bail!("Wrong arguments for {command}"),
        };
        let (path, records, notes) = self.editable_parameter_records(tree)?;
        if let RecordEdit::Destroy { index } = edit {
            let mut updated = records;
            let mut changed = Vec::new();
            for name in name.split_ascii_whitespace() {
                match crate::fid::edit_record(&updated, name, RecordEdit::Destroy { index })? {
                    EditedRecord::Changed(records) => {
                        updated = records;
                        if tree == ParameterTree::Current && index == 0 {
                            let limit = Parameters::open(&self.profile.runtime.join("conpar"))
                                .ok()
                                .and_then(|system| system.number("numrcvrs"))
                                .filter(|count| count.is_finite() && *count >= 1.0)
                                .map_or(1, |count| count.round() as usize);
                            if let Some(records) =
                                crate::fid::remove_array_member(&updated, name, limit)?
                            {
                                updated = records;
                                changed.extend(
                                    ["array", "arraydim", "arrayelemts", "acqcycles"]
                                        .map(str::to_owned),
                                );
                            }
                        }
                        changed.push(name.to_owned());
                    }
                    EditedRecord::InvalidIndex if wanted == 0 => {
                        self.append_transcript(&format!(
                            "destroy: {name} index {index} does not exist"
                        ));
                    }
                    _ => {}
                }
            }
            let removed = !changed.is_empty();
            if removed {
                self.install_edited_records(tree, path, updated, notes, changed)?;
            } else if wanted == 0 && index == 0 {
                bail!("destroy: parameter {name:?} does not exist");
            }
            return Ok(if wanted == 0 {
                Vec::new()
            } else {
                vec![Value::Real(f64::from(removed))]
            });
        }

        let mut output = Vec::new();
        match crate::fid::edit_record(&records, name, edit)? {
            EditedRecord::Changed(records) => {
                let changed = if matches!(command, "setgroup" | "setlimit" | "setenumeral") {
                    Vec::new()
                } else {
                    vec![name.to_owned()]
                };
                self.install_edited_records(tree, path, records, notes, changed)?;
                if command == "create" && wanted > 0 {
                    output.push(Value::Real(1.0));
                }
            }
            EditedRecord::Exists if wanted > 0 => output.push(Value::Real(0.0)),
            EditedRecord::Exists if arguments.len() >= 3 => {}
            EditedRecord::Exists => bail!("create: parameter {name:?} already exists"),
            EditedRecord::Missing if wanted > 0 && command == "setvalue" => {}
            EditedRecord::Missing => bail!("{command}: parameter {name:?} does not exist"),
            EditedRecord::InvalidIndex => {
                self.append_transcript(&format!("setvalue: {name} index does not exist"));
            }
        }
        Ok(output)
    }

    fn get_parameter_type(&mut self, args: &[Value], wanted: usize) -> Result<Vec<Value>> {
        let [name, rest @ ..] = args else {
            bail!("gettype requires a parameter name");
        };
        ensure!(rest.len() <= 1, "gettype accepts one parameter tree");
        let name = name.text()?;
        let subtype_in = |tree| -> Result<Option<i16>> {
            let tree_parameters = self.parameter_tree(tree)?;
            Ok(tree_parameters
                .as_ref()
                .and_then(|params| params.subtype(name))
                .or_else(|| {
                    if tree == ParameterTree::Current {
                        self.recipe.get(name).map(|value| {
                            if matches!(value, Value::Text(_)) {
                                2
                            } else {
                                1
                            }
                        })
                    } else if tree == ParameterTree::Global && self.global_directory(name).is_some()
                    {
                        Some(2)
                    } else {
                        None
                    }
                }))
        };
        let subtype = match rest.first().map(Value::text).transpose()? {
            Some("systemglobal") => self
                .system_parameter_table()?
                .and_then(|params| params.subtype(name)),
            Some(tree) => subtype_in(ParameterTree::parse(tree)?)?,
            None => match subtype_in(ParameterTree::Current)? {
                some @ Some(_) => some,
                None => match subtype_in(ParameterTree::Global)? {
                    some @ Some(_) => some,
                    None => self
                        .system_parameter_table()?
                        .and_then(|params| params.subtype(name)),
                },
            },
        }
        .unwrap_or_default();
        let kind = crate::fid::parameter_subtype_name(subtype);
        if wanted == 0 {
            self.append_transcript(&format!("parameter '{name}': {kind} ({subtype})"));
            return Ok(Vec::new());
        }
        let mut returned = vec![Value::Real(f64::from(subtype))];
        if wanted > 1 {
            returned.push(Value::Text(kind.into()));
        }
        Ok(returned)
    }

    fn set_parameter_type(&mut self, args: &[Value], wanted: usize) -> Result<Vec<Value>> {
        let [names, kind, rest @ ..] = args else {
            bail!("settype requires a parameter name and subtype");
        };
        ensure!(rest.len() <= 1, "settype accepts one parameter tree");
        let names = names.text()?;
        let subtype = crate::fid::parse_parameter_subtype(kind.text()?)?;
        let tree = ParameterTree::parse(
            rest.first()
                .map(Value::text)
                .transpose()?
                .unwrap_or("current"),
        )?;
        let (path, mut records, notes) = self.editable_parameter_records(tree)?;
        let mut changed = false;
        let mut failure = None;
        for name in names
            .split([' ', ',', '\t'])
            .filter(|name| !name.is_empty())
        {
            match crate::fid::edit_record(&records, name, RecordEdit::SetType(subtype)) {
                Ok(EditedRecord::Changed(next)) => {
                    records = next;
                    changed = true;
                }
                Ok(EditedRecord::Missing) if wanted == 0 => {
                    self.append_transcript(&format!("settype: variable '{name}' does not exist"));
                }
                Ok(_) => {}
                Err(error) => {
                    failure = Some(error);
                    break;
                }
            }
        }
        if changed {
            self.install_edited_records(tree, path, records, notes, Vec::new())?;
        }
        if let Some(error) = failure {
            return Err(error);
        }
        Ok(Vec::new())
    }

    fn system_parameter_table(&self) -> Result<Option<Parameters>> {
        let source = self.profile.runtime.join("conpar");
        source
            .is_file()
            .then(|| Parameters::open(&source))
            .transpose()
    }

    fn get_parameter_limit(&mut self, args: &[Value], wanted: usize) -> Result<Vec<Value>> {
        let [name, optional @ ..] = args else {
            bail!("Use getlimit(name[, tree])");
        };
        ensure!(
            optional.len() <= 1 && wanted <= 4,
            "Use getlimit(name[, tree]) with up to four outputs"
        );
        let name = name.text()?;
        let lookup = |parameters: &Parameters| {
            let limits = parameters.limit_report(name, None)?;
            if limits[3] == 0.0 {
                return Some(limits);
            }
            let table = self.system_parameter_table().ok().flatten();
            parameters.limit_report(name, table.as_ref())
        };
        let limits = if let Some(tree) = optional.first() {
            let tree = tree.text()?;
            if tree == "systemglobal" {
                self.system_parameter_table()?.as_ref().and_then(lookup)
            } else {
                self.parameter_tree(ParameterTree::parse(tree)?)?
                    .as_deref()
                    .and_then(lookup)
            }
        } else {
            let current = self.current_parameters().and_then(lookup);
            if current.is_some() {
                current
            } else if let Some(global) = self
                .parameter_tree(ParameterTree::Global)?
                .as_deref()
                .and_then(lookup)
            {
                Some(global)
            } else {
                self.system_parameter_table()?.as_ref().and_then(lookup)
            }
        }
        .with_context(|| format!("getlimit: variable {name:?} does not exist"))?;
        if wanted == 0 {
            let [max, min, step, index] = limits;
            let comment = if index == 0.0 {
                String::new()
            } else {
                format!(" (indexed to {index})")
            };
            let message = format_message(
                "parameter '%s': max=%g min=%g step=%g%s",
                &[
                    Value::Text(name.to_owned()),
                    Value::Real(max),
                    Value::Real(min),
                    Value::Real(step),
                    Value::Text(comment),
                ],
            )?;
            self.append_transcript(&message);
        }
        Ok(limits.into_iter().take(wanted).map(Value::Real).collect())
    }

    fn setprotect(&mut self, args: &[Value], wanted: usize) -> Result<Vec<Value>> {
        const PROTECT_MASK: i32 = 2048;
        let [name, operation, options @ ..] = args else {
            bail!("Use setprotect('name','operation',bits,'tree')");
        };
        ensure!(
            options.len() <= 2,
            "setprotect accepts at most four arguments"
        );
        let name = name.text()?;
        let operation = operation.text()?;
        let option = options.first().map(Value::display).unwrap_or_default();
        let number = option.trim_ascii().parse::<f64>().ok();
        let tree = if operation == "getval" && options.len() == 1 && number.is_none() {
            option.as_str()
        } else if let Some(tree) = options.get(1) {
            tree.text()?
        } else {
            "current"
        };
        let tree = ParameterTree::parse(tree)?;
        ensure!(
            matches!(tree, ParameterTree::Current | ParameterTree::User),
            "setprotect currently supports CURRENT and USERTREE"
        );
        let mask = if operation == "getval" || options.is_empty() {
            0
        } else {
            let number = number
                .context("Expected a numeric protection mask")?
                .trunc();
            ensure!(
                (f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&number),
                "Protection mask exceeds the VNMR integer range"
            );
            number as i32
        };
        let current_path = self.current_procpar();
        let (bytes, notes) = match tree {
            ParameterTree::Current if current_path.is_some() => self.current_parameter_records()?,
            ParameterTree::User => self.user_parameters.as_ref().map_or_else(
                || (Vec::new(), String::new()),
                |tree| (tree.bytes.to_vec(), tree.notes.clone()),
            ),
            _ => (Vec::new(), String::new()),
        };
        let protections = crate::fid::archive_protection_masks(&bytes)?;
        let result = match operation {
            "getval" => {
                let value = protections.get(name);
                let message = value.map_or_else(
                    || format!("setprotect: variable \"{name}\" does not exist"),
                    |value| format!("setprotect: variable \"{name}\" has protection value {value}"),
                );
                Some((
                    Value::Real(f64::from(value.copied().unwrap_or_default())),
                    message,
                ))
            }
            "ison" => {
                let (value, message) = match protections.get(name) {
                    Some(value) if value & mask == mask => (
                        1,
                        format!("setprotect: variable \"{name}\" does have protection {mask} set"),
                    ),
                    Some(_) => (
                        0,
                        format!(
                            "setprotect: variable \"{name}\" does not have protection {mask} set"
                        ),
                    ),
                    None => (
                        -1,
                        format!("setprotect: variable \"{name}\" does not exist"),
                    ),
                };
                Some((Value::Real(f64::from(value)), message))
            }
            "list" => {
                let mut names = protections
                    .iter()
                    .filter(|(_, value)| *value & mask == mask)
                    .map(|(name, _)| name.as_str())
                    .collect::<Vec<_>>()
                    .join(" ");
                if !names.is_empty() {
                    names.push(' ');
                }
                let message = format!("Parameters with bits {mask} set are {names}");
                Some((Value::Text(names), message))
            }
            _ => None,
        };
        if let Some((value, message)) = result {
            if wanted == 0 {
                self.append_transcript(&message);
                return Ok(Vec::new());
            }
            return Ok(vec![value]);
        }

        ensure!(
            matches!(operation, "set" | "on" | "off" | "clear"),
            "Unknown setprotect operation {operation:?}"
        );
        let mut changes = BTreeMap::new();
        let mut error = None;
        if operation == "clear" {
            for (name, value) in protections {
                if value & mask != 0 {
                    changes.insert(name, value & !mask);
                }
            }
        } else {
            for name in name.split([' ', ',', '\t']).filter(|name| !name.is_empty()) {
                let Some(value) = changes.get(name).or_else(|| protections.get(name)).copied()
                else {
                    error = Some(format!("setprotect: variable \"{name}\" does not exist"));
                    break;
                };
                if value & PROTECT_MASK != 0 {
                    error = Some(format!("protection setting for {name} is disallowed"));
                    break;
                }
                let update = match operation {
                    "set" => mask,
                    "on" => value | mask,
                    "off" => value & !mask,
                    _ => unreachable!("setprotect operation checked above"),
                };
                if value != update {
                    changes.insert(name.to_owned(), update);
                }
            }
        }
        if !changes.is_empty() {
            let bytes = crate::fid::edit_archive_protection_masks(&bytes, &changes)?;
            if let Some(current) = current_path.filter(|_| tree == ParameterTree::Current) {
                self.apply_current_parameter_records(current, bytes, notes, Vec::new())?;
            } else if let Some(user) = &self.user_parameters {
                self.user_parameters = Some(super::RecalledParameters::from_bytes(
                    user.path.clone(),
                    bytes,
                    notes,
                )?);
            }
        }
        if let Some(error) = error {
            bail!("{error}");
        }
        Ok(Vec::new())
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
        if index == 1
            && matches!(name, "path3d" | "plane" | "trace" | "index2" | "planeno")
            && let Some(value) = self.recipe.get(name)
        {
            return Ok(value.clone());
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
        if matches!(name, "path3d" | "plane" | "trace") {
            let text = value.text()?;
            match name {
                "path3d" => self.volume_source = None,
                "plane" => ensure!(
                    crate::three_d::Plane::parse(text).is_some(),
                    "Unknown 3D plane"
                ),
                "trace" => ensure!(
                    matches!(text, "f1" | "f2" | "f3"),
                    "Use trace='f1', 'f2' or 'f3'"
                ),
                _ => unreachable!(),
            }
            self.recipe.insert(name.to_owned(), value);
            return Ok(());
        }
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
                            | "pboxonepul"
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
            "f1coef" => {
                let matrix = value.text()?;
                if !matrix.trim().is_empty() {
                    let coefficients = crate::two_d::parse_coefficient_string(matrix)?;
                    ensure!(
                        matches!(coefficients.len(), 4 | 8 | 16),
                        "Expected four, eight, or sixteen f1coef values"
                    );
                }
                let saved = self.current_parameters().expect("Open experiment checked");
                let active = saved.values(name).is_none() || saved.is_active(name);
                self.recipe_active.entry(name.to_owned()).or_insert(active);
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
            "scalesw" | "scalesw1" | "scalesw2" | "downsamp" => {
                ensure!(
                    value.real()?.is_finite(),
                    "Expected a finite frequency-axis scale"
                );
                self.recipe.insert(name.to_owned(), value);
                self.recipe_active.insert(name.to_owned(), true);
            }
            "fiddc3d" | "specdc3d" => {
                let flags = value.text()?;
                ensure!(
                    flags.len() <= 3
                        && flags
                            .bytes()
                            .all(|flag| matches!(flag, b'y' | b'Y' | b'n' | b'N')),
                    "Use up to three y or n DC switches in F3, F1, F2 order"
                );
                self.recipe.insert(name.to_owned(), value);
            }
            "rp1" | "lp1" | "rp2" | "lp2" | "lb1" | "gf" | "gf1" | "gfs" | "gfs1" | "fpmult"
            | "fpmult1" | "daslp" | "rfl" | "rfp" | "rfl1" | "rfp1" | "rfl2" | "rfp2" | "phfid"
            | "phfid1" | "lsfrq" | "lsfrq1" => {
                ensure!(
                    value.real()?.is_finite(),
                    "Expected a finite processing value"
                );
                self.recipe.insert(name.to_owned(), value);
            }
            "fn1" | "fn2" => {
                native::parse(&format!("fn={}", value.real()?))?;
                self.recipe.insert(name.to_owned(), value);
                self.recipe_active.insert(name.to_owned(), true);
            }
            _ => bail!("Assignment for {name} is pending"),
        }
        Ok(())
    }

    fn parameter_tree(&self, tree: ParameterTree) -> Result<Option<Cow<'_, Parameters>>> {
        match tree {
            ParameterTree::Current => Ok(self.current_parameters().map(Cow::Borrowed)),
            ParameterTree::Processed => Ok(self.processed_parameters().map(Cow::Borrowed)),
            ParameterTree::User => Ok(self
                .user_parameters
                .as_ref()
                .map(|tree| Cow::Borrowed(&tree.parameters))),
            ParameterTree::Temporary => Ok(self
                .temporary_parameters
                .as_ref()
                .map(|tree| Cow::Borrowed(&tree.parameters))),
            ParameterTree::SystemGlobal => self
                .system_parameter_table()
                .map(|table| table.map(Cow::Owned)),
            ParameterTree::Global => self
                .profile
                .vnmr_globals_file()
                .ok()
                .filter(|path| path.is_file())
                .map(|path| Parameters::open(&path).map(Cow::Owned))
                .transpose(),
        }
    }

    fn global_directory(&self, name: &str) -> Option<Value> {
        let directory = match name {
            "systemdir" => Some(self.profile.runtime.as_path()),
            "userdir" => self.user_directory.as_deref(),
            _ => None,
        }?;
        Some(Value::Text(directory.to_string_lossy().into_owned()))
    }

    fn getvalue(&mut self, args: &[Value], wanted: usize) -> Result<ReturnSlots> {
        let [name, options @ ..] = args else {
            bail!("getvalue requires a parameter name");
        };
        let name = name.text()?;
        let default = ParameterQuery::Element(1);
        let (query, tree) = match options {
            [] => (default, ParameterTree::Processed),
            [option] => {
                let option = option.display();
                match ParameterQuery::parse(&option) {
                    Some(query) => (query, ParameterTree::Processed),
                    None => (default, ParameterTree::parse(&option)?),
                }
            }
            [query, tree] => (
                ParameterQuery::parse(&query.display()).context("Expected an index or 'size'")?,
                ParameterTree::parse(tree.text()?)?,
            ),
            _ => bail!("getvalue accepts a parameter name, optional index or 'size', and a tree"),
        };
        let directory = if tree == ParameterTree::Global {
            self.global_directory(name)
        } else {
            None
        };
        let params = if directory.is_some() {
            None
        } else {
            self.parameter_tree(tree)?
        };
        let saved = params.as_ref().and_then(|params| params.values(name));
        let recipe = (tree == ParameterTree::Current && self.recipe.contains_key(name))
            || directory.is_some();
        let count = saved.map_or(usize::from(recipe), <[_]>::len);
        if matches!(query, ParameterQuery::Size) {
            if wanted > 0 {
                return Ok(vec![Some(Value::Real(count as f64))]);
            }
            self.append_transcript(&if saved.is_none() && !recipe {
                format!("getvalue: {name} does not exist")
            } else {
                format!("{name} has {count} elements")
            });
            return Ok(Vec::new());
        }
        let ParameterQuery::Element(index) = query else {
            unreachable!();
        };
        let value = if index == 1 && directory.is_some() {
            directory
        } else if (1..=count).contains(&(index as usize)) {
            if tree == ParameterTree::Current {
                Some(self.read_parameter(name, index as usize)?)
            } else {
                let text = &saved.expect("saved parameter")[index as usize - 1];
                if params.as_ref().is_some_and(|params| params.is_string(name)) {
                    Some(Value::Text(text.clone()))
                } else {
                    let number: f64 = text.parse().context("Invalid numeric VNMR parameter")?;
                    ensure!(number.is_finite(), "Non-finite VNMR parameter");
                    Some(Value::Real(number))
                }
            }
        } else {
            None
        };
        let value = value.map(|mut value| {
            if let Value::Text(text) = &mut value {
                let mut end = text.len().min(1022);
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
                text.truncate(end);
            }
            value
        });
        match (value, wanted) {
            (Some(value), 0) => {
                let label = if index == 1 {
                    name.to_owned()
                } else {
                    format!("{name}[{index}]")
                };
                self.append_transcript(&format!("{label} set to {}", value.display()));
                Ok(Vec::new())
            }
            (Some(value), 1) => Ok(vec![Some(value)]),
            (Some(value), _) => Ok(vec![Some(value), Some(Value::Real(1.0))]),
            (None, 2..) => Ok(vec![None, Some(Value::Real(0.0))]),
            (None, _) if count == 0 => bail!("getvalue: variable {name:?} doesn't exist"),
            (None, _) => bail!("getvalue: index {index} of variable {name:?} doesn't exist"),
        }
    }

    fn parameter_is_active(&mut self, args: &[Value], wanted: usize, on: bool) -> Result<Value> {
        let (name, options) = match args {
            [name, options @ ..] if options.len() <= 2 => (name, options),
            _ => {
                self.append_transcript("on and off require a parameter name and optional tree");
                return Ok(Value::Real(-1.0));
            }
        };
        let name = name.text()?;
        let tree = match options.first().map(Value::text).transpose()? {
            Some(name) => match ParameterTree::parse(name) {
                Ok(tree) => tree,
                Err(error) => {
                    self.append_transcript(&error.to_string());
                    return Ok(Value::Real(-1.0));
                }
            },
            None => ParameterTree::Current,
        };
        let recipe = tree == ParameterTree::Current && self.recipe.contains_key(name);
        let directory = tree == ParameterTree::Global && self.global_directory(name).is_some();
        let params = if directory {
            None
        } else {
            self.parameter_tree(tree)?
        };
        let saved = params
            .as_ref()
            .filter(|params| params.values(name).is_some());
        let active = recipe || directory || saved.is_some_and(|params| params.is_active(name));
        let active = if tree == ParameterTree::Current {
            self.recipe_active.get(name).copied().unwrap_or(active)
        } else {
            active
        };
        Ok(Value::Real(if recipe || directory || saved.is_some() {
            ensure!(wanted == 1, "Only one value returned by on or off");
            f64::from(active == on)
        } else {
            -1.0
        }))
    }

    fn select_plane_command(&mut self, name: &str, args: &[Value], wanted: usize) -> Result<()> {
        ensure!(wanted == 0, "{name} has no return values");
        let old = self.displayed_plane.as_ref();
        let mut plane = self
            .read_parameter("plane", 1)
            .ok()
            .and_then(|value| crate::three_d::Plane::parse(value.text().ok()?))
            .unwrap_or(crate::three_d::Plane::F1F3);
        let mut index = old.map_or(1, |value| value.index);
        let mut projection = name == "dproj";
        if projection {
            ensure!(
                args.is_empty()
                    || matches!(args, [Value::Text(plane)]
                    if crate::three_d::Plane::parse(plane).is_some()),
                "Additional VNMR projection display options are pending"
            );
        } else if name == "nextpl" && index > 0 {
            index += 1;
        } else if name == "prevpl" && index > 1 {
            index -= 1;
        }
        let mut numbered = false;
        let mut keep_parameters = matches!(name, "nextpl" | "prevpl");
        for arg in args {
            match arg {
                Value::Text(value) if value == "proj" => projection = true,
                Value::Text(value) if matches!(value.as_str(), "oldpar" | "prev" | "next") => {
                    keep_parameters = true;
                    if value == "next" && index > 0 {
                        index += 1;
                    } else if value == "prev" && index > 1 {
                        index -= 1;
                    }
                }
                Value::Text(value) if value.starts_with("pl") => {
                    let position = value[2..]
                        .parse::<usize>()
                        .context("Invalid VNMR plane number")?;
                    ensure!(
                        !numbered && position <= 2048,
                        "Choose one integer VNMR plane number"
                    );
                    numbered = true;
                    index = position;
                }
                Value::Text(value) => {
                    plane = crate::three_d::Plane::parse(value).context("Unknown 3D plane type")?;
                }
                Value::Real(value) => {
                    ensure!(
                        !numbered && (0.0..=2048.0).contains(value) && value.fract() == 0.0,
                        "Choose one integer VNMR plane number"
                    );
                    numbered = true;
                    index = *value as usize;
                }
            }
        }
        self.show_3d_plane(
            plane,
            if projection { 0 } else { index },
            keep_parameters,
            None,
        )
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
            let exists = if option == Some("systemglobal") {
                self.system_parameter_table()?
                    .is_some_and(|params| params.values(entry).is_some())
            } else {
                let tree = ParameterTree::parse(option.unwrap_or("current"))?;
                (tree == ParameterTree::Current && self.recipe.contains_key(entry))
                    || (tree == ParameterTree::Global && self.global_directory(entry).is_some())
                    || self
                        .parameter_tree(tree)?
                        .is_some_and(|params| params.values(entry).is_some())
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
            "getplane" => {
                ensure!(wanted == 0, "getplane has no return values");
                let mut planes = std::collections::BTreeSet::new();
                let mut paths = Vec::new();
                for arg in args {
                    let value = arg.text()?;
                    if value == "xall" {
                        planes.extend(crate::three_d::Plane::ALL);
                    } else if let Some(plane) = crate::three_d::Plane::parse(value) {
                        planes.insert(plane);
                    } else {
                        ensure!(
                            paths.len() < 2,
                            "getplane accepts an input and output directory"
                        );
                        paths.push(PathBuf::from(value));
                    }
                }
                let mut paths = paths.into_iter();
                self.extract_3d_planes(paths.next(), paths.next(), planes.into_iter().collect())?;
                return Ok(Some(Vec::new()));
            }
            "ft3d" => {
                ensure!(wanted == 0, "ft3d has no return values");
                let mut order = None;
                let mut directory = None;
                for arg in args {
                    let value = arg.text()?;
                    match value {
                        "fg" | "nofdf" => {}
                        "t1t2" | "t2t1" => {
                            ensure!(order.is_none(), "Select one 3D phase order");
                            order = Some(value.to_owned());
                        }
                        path if path.contains('/') => {
                            ensure!(directory.is_none(), "Select one 3D output directory");
                            directory = Some(PathBuf::from(path));
                        }
                        option => bail!("3D processing option {option:?} is pending"),
                    }
                }
                self.process_3d(order, directory)?;
                return Ok(Some(Vec::new()));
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
            "gettype" => return self.get_parameter_type(args, wanted).map(Some),
            "settype" => return self.set_parameter_type(args, wanted).map(Some),
            "getlimit" => return self.get_parameter_limit(args, wanted).map(Some),
            "create" | "destroy" | "setgroup" | "setvalue" | "setlimit" | "setenumeral" => {
                return self.edit_parameter_command(name, args, wanted).map(Some);
            }
            "setprotect" => return self.setprotect(args, wanted).map(Some),
            "fread" => {
                self.read_parameter_file(args)?;
                return Ok(Some(Vec::new()));
            }
            "rtx" => {
                self.import_locked_parameters(args)?;
                return Ok(Some(Vec::new()));
            }
            "rtv" if wanted == 0 => {
                self.copy_saved_parameters(args)?;
                return Ok(Some(Vec::new()));
            }
            "rtv" => {
                return crate::archive::read_values(
                    self.current_procpar().as_deref(),
                    args,
                    wanted,
                )
                .map(Some);
            }
            "dplane" | "dproj" | "nextpl" | "prevpl" => {
                self.select_plane_command(name, args, wanted)?;
                return Ok(Some(Vec::new()));
            }
            "select"
                if self.displayed_plane.is_some()
                    || args
                        .first()
                        .and_then(|value| value.text().ok())
                        .is_some_and(|argument| {
                            crate::three_d::Plane::parse(argument).is_some()
                                || matches!(argument, "proj" | "oldpar" | "next" | "prev")
                                || argument
                                    .strip_prefix("pl")
                                    .is_some_and(|index| index.parse::<usize>().is_ok())
                        }) =>
            {
                self.select_plane_command(name, args, wanted)?;
                return Ok(Some(Vec::new()));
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
                let target = target.text()?;
                ensure!(
                    matches!(target, "error" | "line1" | "line2" | "line3"),
                    "Supported write destinations are error and line1 through line3"
                );
                ensure!(
                    wanted == 0 || wanted == 1 && target == "line3",
                    "Only write('line3', ...) returns formatted text"
                );
                let message = format_message(pattern.text()?, arguments)?;
                if wanted == 1 {
                    return Ok(Some(vec![Value::Text(message)]));
                }
                self.append_transcript(&message);
                self.notice = Some(message);
                return Ok(Some(Vec::new()));
            }
            "exists" => return self.exists(args, wanted, libraries).map(Some),
            "on" | "off" if wanted > 0 => {
                return Ok(Some(vec![self.parameter_is_active(
                    args,
                    wanted,
                    name == "on",
                )?]));
            }
            "strstr" => {
                let [text, needle, options @ ..] = args else {
                    bail!("strstr requires a string and search term");
                };
                ensure!(options.len() <= 1, "strstr accepts one search option");
                let text = text.display();
                let needle = needle.display();
                let last = options
                    .first()
                    .is_some_and(|option| option.display() == "last");
                let index = if needle.is_empty() {
                    Some(0)
                } else if last {
                    text.rfind(&needle)
                } else {
                    text.find(&needle)
                };
                let position = index.map_or(0, |index| index + 1);
                if wanted == 0 {
                    self.append_transcript(&format!("strstr match character is {position}"));
                    return Ok(Some(Vec::new()));
                }
                let mut values = vec![Value::Real(position as f64)];
                if wanted > 1 {
                    let (before, after) =
                        index.filter(|_| text != needle).map_or(("", ""), |index| {
                            (&text[..index], &text[index + needle.len()..])
                        });
                    values.push(Value::Text(before.to_owned()));
                    if wanted > 2 {
                        values.push(Value::Text(after.to_owned()));
                    }
                }
                return Ok(Some(values));
            }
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
                                        | "f1coef"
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
                    _ => unreachable!(),
                };
                return Ok(Some(vec![Value::Real(result)]));
            }
            "getdim" if args.is_empty() => {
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn macro_go_reads_current_after_psg_compile_and_unblocks_on_failure() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("procpar");
        std::fs::write(
            &path,
            b"chYtppm 2 2 8 0 0 2 1 16384 1 64\n1 \"obs\"\n0\n\
            d2acqret 3 1 14 14 14 2 3 24576 1 64\n1 0\n0\n",
        )
        .unwrap();
        let context = eframe::egui::Context::default();
        let mut app = App::with_profile(crate::Profile::default(), context.clone());
        app.recall_parameters(path.clone(), false).unwrap();
        let make_origin = |app: &App| {
            let (bytes, _) = app.current_parameter_snapshot().unwrap();
            app.capture_psg_current_origin(app.current_procpar().unwrap(), bytes.clone())
        };

        let start = |app: &mut App| {
            let libraries = AppDirs::for_workspace(root.path(), None, None).unwrap();
            let task = ScriptTask::start(
                "go\n$channel=chYtppm\n$seconds=d2acqret",
                libraries,
                context.clone(),
            );
            let Event::Request(Request::Call(name, args, 0), reply) =
                task.incoming.recv_timeout(Duration::from_secs(2)).unwrap()
            else {
                panic!("Expected the macro to start with go");
            };
            assert_eq!(name, "go");
            assert!(args.is_empty());
            app.psg_current_origin = Some(make_origin(app));
            app.macro_go_reply(reply, Some(Vec::new()));
            assert!(matches!(task.incoming.try_recv(), Err(TryRecvError::Empty)));
            app.macro_task = Some(task);
        };
        let settle = |app: &mut App| {
            let deadline = Instant::now() + Duration::from_secs(2);
            while app.macro_task.is_some() {
                assert!(Instant::now() < deadline, "Macro did not resume after go");
                app.poll_macro();
                thread::sleep(Duration::from_millis(5));
            }
        };

        use crate::native_acquisition::{Event as AcquisitionEvent, Job, Outcome};
        let install_job = |app: &mut App| {
            let (job, progress) = Job::test_events();
            app.inova_job = Some(job);
            progress
        };
        start(&mut app);
        let progress = install_job(&mut app);
        progress
            .send(AcquisitionEvent::DdsCompiled(
                [
                    (
                        "chYtppm",
                        crate::psg::custom::AcquisitionValue::Channel("dec2"),
                    ),
                    (
                        "d2acqret",
                        crate::psg::custom::AcquisitionValue::IndirectTime(189e-6),
                    ),
                ]
                .into_iter()
                .collect(),
            ))
            .unwrap();
        app.poll_inova(&context);
        assert!(
            app.inova_job.is_some(),
            "Macro should resume before FID delivery"
        );
        let task = app.macro_task.as_ref().unwrap();
        let (name, index, reply) = match task.incoming.recv_timeout(Duration::from_secs(2)).unwrap()
        {
            Event::Request(Request::Read(name, index), reply) => (name, index, reply),
            Event::Finished(result) => panic!("Macro ended before reading CURRENT: {result:?}"),
            _ => panic!("Expected the macro to read CURRENT after go"),
        };
        let value = app.read_parameter(&name, index).unwrap();
        assert_eq!(name, "chYtppm");
        assert_eq!(value, Value::Text("dec2".into()));
        reply.send(Ok(Some(vec![Some(value)]))).unwrap();
        let Event::Request(Request::Read(name, index), reply) =
            task.incoming.recv_timeout(Duration::from_secs(2)).unwrap()
        else {
            panic!("Expected the macro to read the reported indirect delay");
        };
        let value = app.read_parameter(&name, index).unwrap();
        assert_eq!(name, "d2acqret");
        assert_eq!(value, Value::Real(189e-6));
        reply.send(Ok(Some(vec![Some(value)]))).unwrap();
        settle(&mut app);
        assert!(app.last_error.is_none(), "{:?}", app.last_error);

        start(&mut app);
        let progress = install_job(&mut app);
        assert!(app.inova_job.as_ref().unwrap().abort());
        progress
            .send(AcquisitionEvent::Complete(Ok(Outcome {
                archive: None,
                failed: false,
                message: "Simulator canceled before PSG compile".into(),
            })))
            .unwrap();
        app.poll_inova(&context);
        settle(&mut app);
        assert!(
            app.last_error
                .as_deref()
                .unwrap()
                .contains("Simulator canceled")
        );
        app.last_error = None;
        start(&mut app);
        let progress = install_job(&mut app);
        app.recall_parameters(path, false).unwrap();
        progress
            .send(AcquisitionEvent::DdsCompiled(BTreeMap::new()))
            .unwrap();
        app.poll_inova(&context);
        settle(&mut app);
        assert!(
            app.last_error
                .as_deref()
                .unwrap()
                .contains("workspace changed")
        );

        app.last_error = None;
        start(&mut app);
        let progress = install_job(&mut app);
        drop(progress);
        app.poll_inova(&context);
        settle(&mut app);
        assert!(
            app.last_error
                .as_deref()
                .unwrap()
                .contains("worker stopped")
        );
    }
}
