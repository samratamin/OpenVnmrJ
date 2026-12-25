use crate::{
    ACCENT, AMBER, App, BORDER, Component, ConsoleFamily, Domain, INK, MUTED, SURFACE,
    example_path, instrument, signal::Axis,
};
use eframe::egui::{
    self, Align, Button, Color32, Frame, Key, Layout, Margin, RichText, ScrollArea, Stroke,
    TextEdit, TextStyle, Ui, Vec2,
};
use egui_plot::{HLine, Line, Plot, VLine};
use std::{
    fs,
    path::{Path, PathBuf},
};

const CHROME: Color32 = Color32::from_rgb(232, 238, 245);
const PAPER: Color32 = Color32::from_rgb(252, 253, 254);
const SIGNAL: Color32 = Color32::from_rgb(31, 61, 105);

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Parameters {
    Start,
    Acquire,
    #[default]
    Process,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum ParameterPage {
    #[default]
    Standard,
    All,
    Text,
}

#[derive(Default)]
pub(crate) struct WorkspaceUi {
    parameters: Parameters,
    page: ParameterPage,
    locator: Locator,
    hide_locator: bool,
    show_config: bool,
    pan: bool,
    show_phase: bool,
    filter: String,
}

impl WorkspaceUi {
    pub(crate) fn directory(&self) -> Option<&Path> {
        self.locator.directory.as_deref()
    }

    pub(crate) fn show_acquisition_parameters(&mut self) {
        self.parameters = Parameters::Acquire;
        self.page = ParameterPage::Standard;
    }

    pub(crate) fn follow_archive(&mut self, archive: &Path) {
        let archive = archive.canonicalize().unwrap_or_else(|_| archive.into());
        let folder = if archive.file_name().is_some_and(|name| name == "datdir") {
            archive.parent().unwrap_or(&archive)
        } else {
            &archive
        };
        if let Some(parent) = folder.parent()
            && self.locator.directory.as_deref() != Some(parent)
        {
            self.locator.browse(parent.to_path_buf());
        }
    }
}

#[derive(Default)]
struct Locator {
    directory: Option<PathBuf>,
    entries: Vec<(PathBuf, bool)>,
    error: Option<String>,
}

impl Locator {
    fn browse(&mut self, directory: PathBuf) {
        self.entries.clear();
        self.error = None;
        match fs::read_dir(&directory) {
            Ok(entries) => {
                for entry in entries.flatten() {
                    let path = entry.path();
                    let is_dir = path.is_dir();
                    if is_dir
                        || path
                            .file_name()
                            .is_some_and(|name| name == "fid" || name == "data")
                    {
                        let is_archive = is_dir
                            && (path
                                .extension()
                                .is_some_and(|extension| extension == "fid" || extension == "par")
                                || path.join("fid").is_file());
                        self.entries.push((path, is_dir && !is_archive));
                    }
                }
                self.entries.sort_unstable_by(|(a, a_dir), (b, b_dir)| {
                    b_dir
                        .cmp(a_dir)
                        .then_with(|| a.file_name().cmp(&b.file_name()))
                });
            }
            Err(error) => self.error = Some(error.to_string()),
        }
        self.directory = Some(directory);
    }
}

pub(crate) fn apply_style(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Light);
    let mut style = (*ctx.style()).clone();
    let mut visuals = egui::Visuals::light();
    visuals.panel_fill = PAPER;
    visuals.window_fill = SURFACE;
    visuals.faint_bg_color = Color32::from_rgb(239, 244, 249);
    visuals.extreme_bg_color = Color32::WHITE;
    visuals.override_text_color = Some(INK);
    visuals.weak_text_color = Some(MUTED);
    visuals.selection.bg_fill = Color32::from_rgb(209, 227, 245);
    visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT);
    visuals.hyperlink_color = ACCENT;
    visuals.widgets.inactive.bg_fill = Color32::from_rgb(249, 251, 253);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(225, 237, 249);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, ACCENT);
    visuals.widgets.active.bg_fill = visuals.selection.bg_fill;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, ACCENT);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    for widget in [
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
    ] {
        widget.corner_radius = 4.into();
    }
    style.visuals = visuals;
    style.spacing.item_spacing = Vec2::new(8.0, 6.0);
    style.spacing.button_padding = Vec2::new(8.0, 3.0);
    style.spacing.interact_size.y = 23.0;
    style
        .text_styles
        .insert(TextStyle::Body, egui::FontId::proportional(13.0));
    style
        .text_styles
        .insert(TextStyle::Button, egui::FontId::proportional(13.0));
    style
        .text_styles
        .insert(TextStyle::Monospace, egui::FontId::monospace(12.0));
    ctx.set_style(style);
}

impl App {
    pub(crate) fn show_workspace(&mut self, ctx: &egui::Context) {
        if ctx.input_mut(|input| input.consume_key(egui::Modifiers::COMMAND, Key::O)) {
            self.choose_dataset(true);
        }
        self.menus(ctx);
        self.hardware_bar(ctx);
        self.command_strip(ctx);
        if !self.workspace.hide_locator {
            egui::SidePanel::left("locator")
                .default_width(215.0)
                .width_range(160.0..=350.0)
                .frame(Frame::new().fill(SURFACE).inner_margin(10))
                .show(ctx, |ui| self.locator(ui));
        }
        let height = ctx.content_rect().height();
        egui::TopBottomPanel::bottom("parameters")
            .resizable(true)
            .default_height(216.0)
            .height_range(156.0..=(height * 0.52).max(166.0))
            .frame(
                Frame::new()
                    .fill(SURFACE)
                    .inner_margin(Margin::symmetric(12, 8)),
            )
            .show(ctx, |ui| self.parameter_panel(ui));
        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(PAPER)
                    .inner_margin(Margin::symmetric(10, 8)),
            )
            .show(ctx, |ui| self.graphics(ui));

        if self.workspace.show_config {
            let mut open = true;
            egui::Window::new("Instrument Configuration")
                .open(&mut open)
                .default_width(480.0)
                .max_height((height - 100.0).max(240.0))
                .scroll([false, true])
                .show(ctx, |ui| {
                    self.instrument(ui);
                    if let Some(error) = &self.last_error {
                        ui.colored_label(AMBER, error);
                    }
                    if let Some(notice) = &self.notice {
                        ui.label(notice);
                    }
                });
            self.workspace.show_config = open;
        }
    }

    fn menus(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("menus")
            .frame(
                Frame::new()
                    .fill(CHROME)
                    .inner_margin(Margin::symmetric(7, 2)),
            )
            .show(ctx, |ui| {
                egui::MenuBar::new().ui(ui, |ui| {
                    ui.menu_button("File", |ui| {
                        if ui.button("Open…").clicked() {
                            ui.close();
                            self.choose_dataset(true);
                        }
                        if ui.button("Open Data File…").clicked() {
                            ui.close();
                            self.choose_dataset(false);
                        }
                        let can_save = self
                            .loaded
                            .as_ref()
                            .is_some_and(|view| !view.dataset.header.is_spectrum())
                            && !self.processing();
                        if ui
                            .add_enabled(can_save, Button::new("Save FID As…"))
                            .clicked()
                        {
                            ui.close();
                            self.run_command("svf", false);
                        }
                        let can_save_parameters =
                            self.current_parameters().is_some() && !self.processing();
                        if ui
                            .add_enabled(can_save_parameters, Button::new("Save Parameters As…"))
                            .clicked()
                        {
                            ui.close();
                            self.run_command("svp", false);
                        }
                        if let Some(path) = example_path()
                            && ui.button("Open Example").clicked()
                        {
                            ui.close();
                            self.open_dataset(path, 0);
                        }
                        ui.separator();
                        if ui.button("Exit RustNMRJ").clicked() {
                            self.request_close(ctx);
                        }
                    });
                    ui.menu_button("Edit", |ui| {
                        if ui.button("Select Command Line").clicked() {
                            ctx.memory_mut(|memory| memory.request_focus(command_id()));
                            ui.close();
                        }
                        if ui.button("Clear Text Output").clicked() {
                            self.run_command("clear", false);
                            ui.close();
                        }
                    });
                    ui.menu_button("View", |ui| {
                        ui.checkbox(&mut self.workspace.hide_locator, "Hide Locator");
                        if ui.button("Text Output").clicked() {
                            self.workspace.page = ParameterPage::Text;
                            ui.close();
                        }
                        self.display_menu(ui);
                        if ui
                            .add_enabled(
                                self.contours.is_some(),
                                Button::new("Contour Display [dconi]"),
                            )
                            .clicked()
                        {
                            self.run_command("dconi", false);
                            ui.close();
                        }
                    });
                    ui.menu_button("Experiments", |ui| {
                        if ui.button("Experiment Setup").clicked() {
                            self.workspace.parameters = Parameters::Start;
                            self.workspace.page = ParameterPage::Standard;
                            ui.close();
                        }
                        if ui.button("Experiment Parameters").clicked() {
                            self.workspace.page = ParameterPage::All;
                            ui.close();
                        }
                    });
                    ui.menu_button("Acquisition", |ui| {
                        if ui.button("Acquisition Parameters").clicked() {
                            self.workspace.parameters = Parameters::Acquire;
                            self.workspace.page = ParameterPage::Standard;
                            ui.close();
                        }
                        if ui.button("Refresh Status").clicked() {
                            self.refresh_report();
                            ui.close();
                        }
                    });
                    ui.menu_button("Process", |ui| {
                        let ready = self.can_transform();
                        for (label, command) in [
                            ("Process and Display 1D [wft]", "wft"),
                            ("Fourier Transform [ft]", "ft"),
                        ] {
                            if ui.add_enabled(ready, Button::new(label)).clicked() {
                                ui.close();
                                self.run_command(command, false);
                            }
                        }
                        if ui
                            .add_enabled(
                                self.can_process_2d(),
                                Button::new("Process and Display 2D [wft2da]"),
                            )
                            .clicked()
                        {
                            self.run_command("wft2da", false);
                            ui.close();
                        }
                        if ui.button("Processing Parameters").clicked() {
                            self.workspace.parameters = Parameters::Process;
                            self.workspace.page = ParameterPage::Standard;
                            ui.close();
                        }
                    });
                    ui.menu_button("Tools", |ui| {
                        if ui.button("Instrument Configuration…").clicked() {
                            self.open_config();
                            ui.close();
                        }
                    });
                    ui.menu_button("Help", |ui| {
                        if ui.button("VNMR Commands").clicked() {
                            self.workspace.page = ParameterPage::Text;
                            self.run_command("help", false);
                            ui.close();
                        }
                    });
                });
            });
    }

    fn display_menu(&mut self, ui: &mut Ui) {
        for (label, command, available) in [
            ("Display FID [df]", "df", self.can_transform()),
            (
                "Display Spectrum [ds]",
                "ds",
                self.has_spectrum() && self.data_task.is_none(),
            ),
        ] {
            if ui.add_enabled(available, Button::new(label)).clicked() {
                self.run_command(command, false);
                ui.close();
            }
        }
    }

    fn hardware_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("hardware")
            .frame(
                Frame::new()
                    .fill(SURFACE)
                    .inner_margin(Margin::symmetric(12, 5)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui
                        .button("Open…")
                        .on_hover_text("Open a VNMR experiment folder")
                        .clicked()
                    {
                        self.choose_dataset(true);
                    }
                    if ui.button("Locator").clicked() {
                        self.workspace.hide_locator = !self.workspace.hide_locator;
                    }
                    ui.separator();
                    if ui.button("System Status").clicked() {
                        self.open_config();
                    }
                    if self.report_task.is_some() {
                        ui.spinner();
                    }
                    let status = if self.profile.console == ConsoleFamily::Offline {
                        "Console offline"
                    } else {
                        &self.report.summary
                    };
                    let color = if self.report.ready { ACCENT } else { MUTED };
                    ui.colored_label(color, status)
                        .on_hover_text(&self.report.details);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let status = self.recent_hardware();
                        for (short, reading) in [
                            (
                                "Temp",
                                status.map(|value| {
                                    crate::inova::control::Snapshot::temp_label(value.temp)
                                }),
                            ),
                            ("Spin", status.map(|value| format!("{} Hz", value.spin_hz))),
                            ("Lock", status.map(|value| value.lock_state().into())),
                        ] {
                            ui.label(
                                RichText::new(format!(
                                    "{short}  {}",
                                    reading.as_deref().unwrap_or("—")
                                ))
                                .color(MUTED),
                            );
                            ui.separator();
                        }
                    });
                });
            });
    }

    fn open_config(&mut self) {
        if !self.workspace.show_config {
            self.draft = self.profile.clone();
            self.workspace.show_config = true;
        }
    }

    fn command_strip(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::top("vnmr-command")
            .frame(
                Frame::new()
                    .fill(CHROME)
                    .inner_margin(Margin::symmetric(12, 5)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.strong("Command");
                    let entry = ui.add(
                        TextEdit::singleline(&mut self.command_input)
                            .id(command_id())
                            .font(TextStyle::Monospace)
                            .desired_width((ui.available_width() - 175.0).max(100.0)),
                    );
                    if entry.has_focus() {
                        if ui.input(|input| input.key_pressed(Key::ArrowUp)) {
                            self.history_position = self.history_position.saturating_sub(1);
                            if let Some(line) = self.command_history.get(self.history_position) {
                                self.command_input.clone_from(line);
                            }
                        } else if ui.input(|input| input.key_pressed(Key::ArrowDown)) {
                            self.history_position =
                                (self.history_position + 1).min(self.command_history.len());
                            self.command_input = self
                                .command_history
                                .get(self.history_position)
                                .cloned()
                                .unwrap_or_default();
                        }
                    }
                    let enter =
                        entry.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
                    if (ui.button("Run").clicked() || enter)
                        && !self.command_input.trim().is_empty()
                    {
                        let line = std::mem::take(&mut self.command_input);
                        self.run_command(&line, true);
                        entry.request_focus();
                    }
                    if ui.button("Text Output").clicked() {
                        self.workspace.page = ParameterPage::Text;
                    }
                });
                let (message, color) = if let Some(error) = &self.last_error {
                    (error.as_str(), AMBER)
                } else if self.two_d_task.is_some() {
                    ("Processing F2 and F1…", MUTED)
                } else if self.data_task.is_some() {
                    ("Reading experiment data…", MUTED)
                } else if let Some(notice) = &self.notice {
                    (notice.as_str(), ACCENT)
                } else if let Some(loaded) = &self.loaded {
                    (
                        loaded
                            .dataset
                            .data_path
                            .to_str()
                            .unwrap_or("Experiment loaded"),
                        MUTED,
                    )
                } else {
                    ("Ready", MUTED)
                };
                ui.add(egui::Label::new(RichText::new(message).size(11.5).color(color)).truncate())
                    .on_hover_text(message);
            });
    }

    fn locator(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Locator").strong().size(15.0));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.small_button("×").on_hover_text("Hide Locator").clicked() {
                    self.workspace.hide_locator = true;
                }
            });
        });
        ui.separator();
        ui.horizontal(|ui| {
            ui.strong("Files");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.small_button("Browse…").clicked() {
                    let mut dialog = rfd::FileDialog::new().set_title("Choose Locator directory");
                    if let Some(current) = self.workspace.directory() {
                        dialog = dialog.set_directory(current);
                    }
                    if let Some(directory) = dialog.pick_folder() {
                        self.workspace.locator.browse(directory);
                    }
                }
                if ui
                    .small_button("Up")
                    .on_hover_text("Parent directory")
                    .clicked()
                    && let Some(parent) = self.workspace.directory().and_then(Path::parent)
                {
                    self.workspace.locator.browse(parent.to_path_buf());
                }
            });
        });
        if let Some(path) = self.workspace.directory() {
            let title = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("/");
            ui.add(egui::Label::new(RichText::new(title).color(MUTED)).truncate())
                .on_hover_text(path.display().to_string());
        }
        ui.separator();
        let mut browse = None;
        let mut open = None;
        let active = self.loaded.as_ref().map(|data| &data.dataset.directory);
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if let Some(error) = &self.workspace.locator.error {
                    ui.colored_label(AMBER, error);
                }
                if self.workspace.locator.entries.is_empty() {
                    ui.label(RichText::new("No VNMR data listed").color(MUTED));
                }
                for (path, is_dir) in &self.workspace.locator.entries {
                    let label = path.file_name().unwrap_or_default().to_string_lossy();
                    let label = if *is_dir {
                        format!("›  {label}")
                    } else {
                        format!("    {label}")
                    };
                    if ui
                        .add(
                            Button::selectable(
                                active.is_some_and(|selected| selected == path),
                                label,
                            )
                            .truncate(),
                        )
                        .on_hover_text(path.display().to_string())
                        .clicked()
                    {
                        if *is_dir {
                            browse = Some(path.clone());
                        } else {
                            open = Some(path.clone());
                        }
                    }
                }
            });
        if let Some(path) = browse {
            self.workspace.locator.browse(path);
        }
        if let Some(path) = open {
            self.open_dataset(path, 0);
        }
    }

    fn has_spectrum(&self) -> bool {
        self.loaded
            .as_ref()
            .is_some_and(|data| data.spectrum.is_some())
    }

    fn can_transform(&self) -> bool {
        !self.processing()
            && self.macro_task.is_none()
            && self
                .loaded
                .as_ref()
                .is_some_and(|data| !data.dataset.header.is_spectrum())
    }

    fn can_process_2d(&self) -> bool {
        self.can_transform()
            && self
                .loaded
                .as_ref()
                .is_some_and(|data| data.dataset.params.number("ni").is_some_and(|ni| ni > 1.0))
    }

    fn graphics(&mut self, ui: &mut Ui) {
        if self.contour_visible && self.contours.is_some() {
            self.graphics_2d(ui);
            return;
        }
        ui.horizontal(|ui| {
            ui.strong("Graphics");
            ui.separator();
            if let Some(data) = &self.loaded {
                ui.label(
                    data.dataset
                        .directory
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy(),
                );
                ui.separator();
                let label = match self.domain {
                    Domain::Spectrum => "Spectrum",
                    Domain::Fid => "FID",
                };
                ui.label(RichText::new(label).color(MUTED));
                if !data.dataset.header.is_spectrum() {
                    ui.label(RichText::new(format!("CT {}", data.fid.transients)).color(MUTED))
                        .on_hover_text("Completed transients in this block");
                }
                let total = data.dataset.header.trace_count();
                if total > 1 {
                    let mut trace = data.index + 1;
                    let path = data.dataset.data_path.clone();
                    ui.add_enabled_ui(self.data_task.is_none(), |ui| {
                        if ui
                            .add(
                                egui::DragValue::new(&mut trace)
                                    .prefix("Trace ")
                                    .range(1..=total),
                            )
                            .changed()
                        {
                            self.open_dataset(path, trace - 1);
                        }
                    });
                }
            }
        });
        ui.separator();
        if self.workspace.show_phase && self.domain == Domain::Spectrum {
            self.display_parameters(ui);
        }
        let Some(data) = &self.loaded else {
            ui.centered_and_justified(|ui| {
                if self.data_task.is_some() {
                    ui.spinner();
                } else if ui.button("Open VNMR Data…").clicked() {
                    self.choose_dataset(true);
                }
            });
            return;
        };

        let axis = Axis::for_trace(data, self.domain);
        let unit = axis.unit();
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Left / right click: cursors   ·   Scroll: vertical scale")
                    .size(11.0)
                    .color(MUTED),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let [left, right] = self.curve.cursors;
                if let (Some(a), Some(b)) = (left, right) {
                    ui.monospace(format!("Δ {:.4} {unit}", (a - b).abs()));
                }
                if let Some(cursor) = left.or(right) {
                    ui.monospace(format!("cr {cursor:.4} {unit}"));
                }
            });
        });
        let width = (ui.available_width() - 94.0).max(190.0);
        let height = ui.available_height().max(75.0);
        ui.horizontal_top(|ui| {
            self.spectrum_plot(ui, width, height, unit);
            ui.vertical(|ui| {
                ui.set_width(76.0);
                self.graphics_tools(ui);
            });
        });
    }

    fn graphics_2d(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.strong("Graphics");
            ui.separator();
            ui.label("2D Contours");
            if ui.button("Full").clicked() {
                self.contour_id = self.contour_id.wrapping_add(1);
            }
            if ui.button("FID").on_hover_text("df").clicked() {
                self.run_command("df", false);
            }
            ui.separator();
            ui.add(egui::Slider::new(&mut self.contour_level, 0..=8).text("Minimum level"));
            ui.checkbox(&mut self.contour_negative, "Negative contours");
        });
        ui.separator();
        if let Some(contours) = &self.contours {
            contours.draw(
                ui,
                self.contour_id,
                self.contour_level,
                self.contour_negative,
            );
        }
    }

    fn spectrum_plot(&mut self, ui: &mut Ui, width: f32, height: f32, unit: &str) {
        let mut plot = Plot::new("vnmr-graphics")
            .width(width)
            .height(height)
            .show_x(false)
            .show_y(false)
            .show_axes([true, false])
            .show_grid(false)
            .show_background(false)
            .x_axis_label(unit)
            .include_y(0.0)
            .invert_x(self.domain == Domain::Spectrum)
            .allow_double_click_reset(false)
            .allow_boxed_zoom(false)
            .allow_zoom(false)
            .allow_scroll(false)
            .allow_drag([self.workspace.pan, false]);
        if std::mem::take(&mut self.curve.reset_bounds) {
            plot = plot.reset();
        }
        let x_range = self.curve.x_range.take();
        let points = self.curve.points.as_slice();
        let (mut low, mut high) = (0.0_f64, 0.0_f64);
        for point in points {
            low = low.min(point.y);
            high = high.max(point.y);
        }
        let pad = (high - low).max(1.0) * 0.08;
        let scale = &mut self.curve.vertical_scale;
        let cursors = &mut self.curve.cursors;
        let scroll = ui.input(|input| input.smooth_scroll_delta.y);
        let response = plot.show(ui, |plot_ui| {
            if let Some([min, max]) = x_range {
                plot_ui.set_plot_bounds_x(min..=max);
            }
            if plot_ui.response().hovered() {
                *scale = (*scale * (f64::from(scroll) * 0.009).exp()).clamp(0.04, 400.0);
            }
            plot_ui.set_plot_bounds_y((low - pad) / *scale..=(high + pad) / *scale);
            if let Some(point) = plot_ui.pointer_coordinate() {
                for (index, button) in
                    [egui::PointerButton::Primary, egui::PointerButton::Secondary]
                        .into_iter()
                        .enumerate()
                {
                    if plot_ui.response().clicked_by(button) {
                        cursors[index] = Some(point.x);
                    }
                }
            }
            plot_ui.hline(HLine::new("Zero", 0.0).color(BORDER).allow_hover(false));
            plot_ui.line(
                Line::new("Signal", points)
                    .color(SIGNAL)
                    .width(1.15_f32)
                    .allow_hover(false),
            );
            for (index, cursor) in cursors.iter().enumerate() {
                if let Some(x) = cursor {
                    let color = if index == 0 { ACCENT } else { AMBER };
                    plot_ui.vline(
                        VLine::new(format!("Cursor {}", index + 1), *x)
                            .color(color)
                            .allow_hover(false),
                    );
                }
            }
        });
        let bounds = response.transform.bounds();
        self.curve.drawn_bounds_x = Some([bounds.min()[0], bounds.max()[0]]);
    }

    fn graphics_tools(&mut self, ui: &mut Ui) {
        let ready = self.data_task.is_none();
        let fid = self.domain == Domain::Fid;
        for (label, command, selected, enabled) in [
            ("Spectrum", "ds", !fid, self.has_spectrum()),
            ("FID", "df", fid, self.can_transform()),
        ] {
            if tool(ui, label, selected, ready && enabled).clicked() && !selected {
                self.run_command(command, false);
            }
        }
        ui.separator();
        if tool(ui, "Full", false, true)
            .on_hover_text("Full spectral width and reset vertical scale")
            .clicked()
        {
            self.curve.reset();
        }
        let range = self.curve.cursor_range();
        if tool(ui, "Expand", false, range.is_some())
            .on_hover_text("Set both cursors, then expand the region between them")
            .clicked()
        {
            self.curve.x_range = range;
        }
        if tool(ui, "Pan", self.workspace.pan, true)
            .on_hover_text("Drag the spectrum horizontally")
            .clicked()
        {
            self.workspace.pan = !self.workspace.pan;
        }
        if tool(ui, "Phase", self.workspace.show_phase, !fid).clicked() {
            self.workspace.show_phase = !self.workspace.show_phase;
        }
        if tool(
            ui,
            "Clear",
            false,
            self.curve.cursors.iter().any(Option::is_some),
        )
        .on_hover_text("Clear cursors")
        .clicked()
        {
            self.curve.cursors = [None, None];
        }
    }

    fn parameter_panel(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            for (tab, title) in [
                (Parameters::Start, "Start"),
                (Parameters::Acquire, "Acquire"),
                (Parameters::Process, "Process"),
            ] {
                if ui
                    .selectable_label(self.workspace.parameters == tab, title)
                    .clicked()
                {
                    self.workspace.parameters = tab;
                    self.workspace.page = ParameterPage::Standard;
                }
            }
            ui.separator();
            match self.workspace.parameters {
                Parameters::Start => {
                    if ui.button("Open…").clicked() {
                        self.choose_dataset(true);
                    }
                    if ui.button("System Status").clicked() {
                        self.open_config();
                    }
                }
                Parameters::Acquire => self.acquisition_actions(ui),
                Parameters::Process => {
                    let enabled = self.can_transform();
                    let is_2d = self.can_process_2d();
                    let actions = if is_2d {
                        [
                            ("Transform 2D", "ft2da"),
                            ("Weight & Transform 2D", "wft2da"),
                        ]
                    } else {
                        [("Transform", "ft"), ("Weight & Transform", "wft")]
                    };
                    for (label, command) in actions {
                        if ui
                            .add_enabled(enabled, Button::new(label))
                            .on_hover_text(command)
                            .clicked()
                        {
                            self.run_command(command, false);
                        }
                    }
                    let (available, display) = if is_2d {
                        (self.contours.is_some(), "dconi")
                    } else {
                        (self.has_spectrum(), "ds")
                    };
                    if ui
                        .add_enabled(!self.processing() && available, Button::new("Display"))
                        .on_hover_text(display)
                        .clicked()
                    {
                        self.run_command(display, false);
                    }
                }
            }
        });
        ui.separator();
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(104.0);
                for (page, label) in [
                    (
                        ParameterPage::Standard,
                        match self.workspace.parameters {
                            Parameters::Start => "Standard",
                            Parameters::Acquire => "Acquisition",
                            Parameters::Process => "Default",
                        },
                    ),
                    (ParameterPage::All, "Parameters"),
                    (ParameterPage::Text, "Text Output"),
                ] {
                    if tool(ui, label, self.workspace.page == page, true).clicked() {
                        self.workspace.page = page;
                    }
                }
            });
            ui.separator();
            ui.vertical(|ui| {
                if self.workspace.page == ParameterPage::All {
                    self.all_parameters(ui);
                } else {
                    ScrollArea::vertical()
                        .id_salt("parameter-content")
                        .stick_to_bottom(self.workspace.page == ParameterPage::Text)
                        .auto_shrink([false, false])
                        .show(ui, |ui| match self.workspace.page {
                            ParameterPage::Text => {
                                if self.transcript.is_empty() && self.acquisition_output.is_empty()
                                {
                                    ui.label(
                                        RichText::new(
                                            "Command and acquisition messages appear here",
                                        )
                                        .color(MUTED),
                                    );
                                }
                                if !self.transcript.is_empty() {
                                    ui.monospace(&self.transcript);
                                }
                                if !self.acquisition_output.is_empty() {
                                    ui.monospace(&self.acquisition_output);
                                }
                            }
                            ParameterPage::Standard => match self.workspace.parameters {
                                Parameters::Start => self.start_parameters(ui),
                                Parameters::Acquire => self.acquire_parameters(ui),
                                Parameters::Process => self.process_parameters(ui),
                            },
                            ParameterPage::All => unreachable!(),
                        });
                }
            });
        });
    }

    fn start_parameters(&mut self, ui: &mut Ui) {
        self.read_parameter_grid(
            ui,
            "sample-parameters",
            &[
                ("Pulse sequence", "seqfil", ""),
                ("Sample", "samplename", ""),
                ("Solvent", "solvent", ""),
                ("Probe", "probe_", ""),
                ("Observe nucleus", "tn", ""),
                ("Observe frequency", "sfrq", "MHz"),
            ],
        );
        if let Some(notes) = self
            .inova_template
            .as_ref()
            .map(|current| &current.notes)
            .or_else(|| self.loaded.as_ref().map(|data| &data.notes))
            .filter(|notes| !notes.is_empty())
        {
            ui.add_space(5.0);
            ui.label(notes);
        }
    }

    fn acquire_parameters(&mut self, ui: &mut Ui) {
        self.read_parameter_grid(
            ui,
            "acquisition-parameters",
            &[
                ("Number of scans", "nt", ""),
                ("Steady-state scans", "ss", ""),
                ("Acquisition time", "at", "s"),
                ("Sweep width", "sw", "Hz"),
                ("Acquired points", "np", ""),
                ("Relaxation delay", "d1", "s"),
                ("Pulse width", "pw", "µs"),
                ("Receiver gain", "gain", "dB"),
            ],
        );
        if self.profile.console.uses_tcp_broker() || self.profile.console.is_dds() {
            if ui.button("Select Compiled PSG Bundle…").clicked() {
                let mut dialog = rfd::FileDialog::new().set_title("Select console PSG bundle");
                if let Some(path) = &self.compiled_program {
                    dialog = dialog.set_directory(path);
                }
                if let Some(path) = dialog.pick_folder() {
                    self.compiled_program = Some(path);
                }
            }
            if let Some(path) = &self.compiled_program {
                ui.label(path.display().to_string());
            }
        } else if !cfg!(feature = "reference-runtime")
            || self.profile.console == ConsoleFamily::Offline
        {
            ui.label(RichText::new("Console commands unavailable").color(MUTED));
        } else if ui.button("Select Calibrated procpar…").clicked()
            && let Some(path) = rfd::FileDialog::new()
                .set_title("Select calibrated VNMR parameters")
                .pick_file()
        {
            self.template = Some(path);
        }
        if let Some(template) = &self.template {
            ui.label(template.display().to_string());
        }
    }

    fn acquisition_actions(&mut self, ui: &mut Ui) {
        let can_compile = matches!(
            self.profile.console,
            ConsoleFamily::Inova | ConsoleFamily::Mr
        );
        let native = self.profile.console.uses_tcp_broker() || self.profile.console.is_dds();
        let idle = self.acquisition_task.is_none() && self.inova_job.is_none();
        let reference_ready = cfg!(feature = "reference-runtime") && self.report.ready;
        let can_start = idle
            && if native {
                self.compiled_program.is_some()
                    || (can_compile && self.current_parameters().is_some())
            } else {
                reference_ready && self.template.is_some()
            };
        let can_abort = if native {
            self.inova_job.is_some()
        } else {
            idle && reference_ready
        };
        if ui
            .add_enabled(can_start, Button::new("Acquire"))
            .on_hover_text("go")
            .clicked()
        {
            self.workspace.page = ParameterPage::Text;
            self.run_command("go", false);
        }
        if ui
            .add_enabled(can_abort, Button::new("Abort"))
            .on_hover_text("aa")
            .clicked()
        {
            self.workspace.page = ParameterPage::Text;
            self.run_command("aa", false);
        }
        if ui.button("Check Status").clicked() {
            self.refresh_report();
            self.open_config();
        }
        let can_open = if native {
            self.latest_native_fid.is_some()
        } else {
            cfg!(feature = "reference-runtime") && self.profile.console != ConsoleFamily::Offline
        };
        if ui
            .add_enabled(can_open, Button::new("Open Latest FID"))
            .clicked()
        {
            let path = if native {
                self.latest_native_fid
                    .clone()
                    .ok_or_else(|| anyhow::anyhow!("No native acquisition data yet"))
            } else {
                instrument::latest_fid(&self.profile)
            };
            match path {
                Ok(path) => self.open_dataset(path, 0),
                Err(error) => self.last_error = Some(format!("{error:#}")),
            }
        }
    }

    fn read_parameter_grid(&self, ui: &mut Ui, id: &str, fields: &[(&str, &str, &str)]) {
        let Some(params) = self.current_parameters() else {
            ui.label(RichText::new("Open a VNMR experiment to see its parameters").color(MUTED));
            return;
        };
        egui::Grid::new(id)
            .num_columns(6)
            .spacing([15.0, 6.0])
            .show(ui, |ui| {
                for row in fields.chunks(2) {
                    for (label, key, units) in row {
                        ui.label(*label);
                        ui.label(RichText::new(*key).monospace().color(MUTED));
                        if let Some(value) = self
                            .recipe
                            .get(*key)
                            .and_then(|value| value.real().ok())
                            .or_else(|| params.number(key))
                        {
                            ui.monospace(format!("{} {units}", concise_number(value)));
                        } else {
                            ui.monospace(
                                params
                                    .text(key)
                                    .filter(|value| !value.is_empty())
                                    .unwrap_or("—"),
                            );
                        }
                    }
                    ui.end_row();
                }
            });
    }

    fn process_parameters(&mut self, ui: &mut Ui) {
        let Some(data) = &self.loaded else {
            ui.label(RichText::new("Open VNMR data to set processing parameters").color(MUTED));
            return;
        };
        let params = &data.dataset.params;
        let mut lb = self
            .line_broadening
            .or_else(|| {
                params
                    .is_active("lb")
                    .then(|| params.number("lb"))
                    .flatten()
            })
            .unwrap_or(0.0);
        let mut points = self
            .fourier_points
            .map(|n| (n * 2) as u32)
            .or_else(|| {
                params
                    .number("fn")
                    .map(|n| n.clamp(0.0, 1_048_576.0) as u32)
            })
            .unwrap_or(0);
        if params.number("ni").is_some_and(|ni| ni > 1.0) {
            let method = self
                .recipe
                .get("proc1")
                .map(crate::Value::display)
                .unwrap_or_else(|| params.text("proc1").unwrap_or("ft").to_owned());
            let ni = params.number("ni").unwrap_or_default();
            let sw = concise_number(params.number("sw1").unwrap_or_default());
            ui.horizontal(|ui| {
                ui.label("F1 method (proc1)");
                egui::ComboBox::from_id_salt("proc1")
                    .selected_text(if method == "ft" {
                        "Fourier transform"
                    } else {
                        "Saved method"
                    })
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_label(method == "ft", "Fourier transform")
                            .clicked()
                        {
                            self.run_command("proc1='ft'", false);
                        }
                        if ui
                            .selectable_label(method != "ft", "Linear prediction")
                            .clicked()
                        {
                            self.run_command("proc1='lp'", false);
                        }
                    });
                ui.label(format!("ni {ni}    sw1 {sw} Hz"));
            });
        }
        let can_transform = self.can_transform();
        ui.horizontal_wrapped(|ui| {
            ui.add_enabled_ui(can_transform, |ui| {
                ui.label("Line broadening");
                if ui
                    .add(
                        egui::DragValue::new(&mut lb)
                            .speed(0.1)
                            .range(0.0..=1_000_000.0)
                            .suffix(" Hz"),
                    )
                    .on_hover_text("lb · exponential weighting")
                    .changed()
                {
                    self.run_command(&format!("lb={lb}"), false);
                }
                ui.separator();
                ui.label("Transform size");
                egui::ComboBox::from_id_salt("fn")
                    .selected_text(if points == 0 {
                        "Auto".into()
                    } else {
                        points.to_string()
                    })
                    .show_ui(ui, |ui| {
                        for value in std::iter::once(0).chain((1..=20).map(|power| 1 << power)) {
                            let label = if value == 0 {
                                "Auto".into()
                            } else {
                                value.to_string()
                            };
                            if ui.selectable_value(&mut points, value, label).changed() {
                                self.run_command(&format!("fn={value}"), false);
                            }
                        }
                    });
            });
        });
        self.display_parameters(ui);
    }

    fn display_parameters(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.label("Display mode");
            let previous = self.component;
            egui::ComboBox::from_id_salt("component")
                .selected_text(component_label(self.component))
                .show_ui(ui, |ui| {
                    for component in [Component::Real, Component::Imaginary, Component::Magnitude] {
                        ui.selectable_value(
                            &mut self.component,
                            component,
                            component_label(component),
                        );
                    }
                });
            if self.component != previous {
                self.build_plot();
            }
            ui.add_enabled_ui(
                self.domain == Domain::Spectrum
                    && self.component != Component::Magnitude
                    && self.data_task.is_none(),
                |ui| {
                    ui.separator();
                    let mut phase = self.phase;
                    let mut slope = self.first_order_phase;
                    ui.label("Zero order (rp)");
                    if ui
                        .add(egui::DragValue::new(&mut phase).speed(0.25).suffix("°"))
                        .changed()
                    {
                        self.run_command(&format!("rp={phase}"), false);
                    }
                    ui.label("First order (lp)");
                    if ui
                        .add(egui::DragValue::new(&mut slope).speed(0.25).suffix("°"))
                        .changed()
                    {
                        self.run_command(&format!("lp={slope}"), false);
                    }
                },
            );
        });
    }

    fn all_parameters(&mut self, ui: &mut Ui) {
        let Some(loaded) = &self.loaded else {
            ui.label(RichText::new("Open VNMR data to see its parameters").color(MUTED));
            return;
        };
        if let Some(error) = &loaded.dataset.metadata_error {
            ui.colored_label(AMBER, error);
        }
        ui.add(
            TextEdit::singleline(&mut self.workspace.filter).hint_text("Filter parameter names"),
        );
        let filter = self.workspace.filter.to_ascii_lowercase();
        ScrollArea::vertical()
            .id_salt("procpar-list")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                egui::Grid::new("procpar")
                    .num_columns(2)
                    .striped(true)
                    .show(ui, |ui| {
                        for (name, values) in loaded
                            .dataset
                            .params
                            .iter()
                            .filter(|(name, _)| name.to_ascii_lowercase().contains(&filter))
                        {
                            ui.monospace(name);
                            let edited = match name {
                                "rp" => Some(self.phase as f64),
                                "lp" => Some(self.first_order_phase as f64),
                                "lb" => self.line_broadening,
                                "fn" => self.fourier_points.map(|count| (count * 2) as f64),
                                _ => None,
                            };
                            ui.label(edited.map_or_else(
                                || {
                                    values
                                        .iter()
                                        .take(10)
                                        .cloned()
                                        .collect::<Vec<_>>()
                                        .join(", ")
                                },
                                concise_number,
                            ));
                            ui.end_row();
                        }
                    });
            });
    }
}

fn concise_number(value: f64) -> String {
    format!("{value:.6}")
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_owned()
}

fn component_label(component: Component) -> &'static str {
    match component {
        Component::Real => "Real",
        Component::Imaginary => "Imaginary",
        Component::Magnitude => "Magnitude",
    }
}

fn command_id() -> egui::Id {
    egui::Id::new("vnmr-command-input")
}

fn tool(ui: &mut Ui, title: &str, selected: bool, enabled: bool) -> egui::Response {
    let button =
        Button::selectable(selected, title).min_size(Vec2::new(ui.available_width(), 23.0));
    ui.add_enabled(enabled, button)
}
