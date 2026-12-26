// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

use crate::{
    App,
    inova::control::{self, Request, Response},
    instrument::ConsoleFamily,
    macro_task::Reply,
    magic::Value,
};
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    io::Write,
    path::PathBuf,
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::{Duration, Instant},
};

pub(crate) struct Task {
    response: Receiver<(Result<Response>, Result<PathBuf>)>,
    sent: Instant,
    script: Option<(Reply, usize, bool)>,
}

impl App {
    pub(crate) fn hardware_available(&self) -> bool {
        (self.profile.console == ConsoleFamily::Inova || self.profile.console.is_dds())
            && self.inova_job.is_none()
            && self.acquisition_task.is_none()
            && self.hardware_task.is_none()
    }

    pub(crate) fn start_hardware(
        &mut self,
        request: Request,
        script: Option<(Reply, usize, bool)>,
    ) -> Result<()> {
        ensure!(
            self.hardware_available(),
            "Console hardware controls are unavailable while acquisition is in progress"
        );
        let family = self.profile.console;
        let address = if family.is_dds() {
            self.profile.dds_interface()?
        } else {
            self.profile.tcp_console_target()?
        };
        let runtime = self.profile.runtime.clone();
        let globals = if family.is_dds() {
            self.profile.vnmr_globals_file().ok()
        } else {
            None
        };
        let mas_port = self.profile.inova_mas_port.clone();
        let spinner_limit = self.profile.inova_spinner_limit_hz;
        let parameters = self.current_parameters().cloned();
        let gui = self.ui_context.clone();
        let (send, response) = mpsc::channel();
        thread::spawn(move || {
            let stage = Instant::now();
            let mut log = new_log(family);
            let description = request.description();
            if let Ok((file, _)) = &mut log {
                let _ = writeln!(
                    file,
                    "{} {address} · {description} · {}",
                    family.label(),
                    runtime.display()
                );
            }
            let result = if family.is_dds() {
                crate::ddr::hardware(
                    address,
                    family,
                    crate::ddr::HardwareSite {
                        runtime: &runtime,
                        globals: globals.as_deref(),
                        spinner_limit,
                    },
                    request,
                    parameters.as_ref(),
                )
            } else {
                control::run(
                    address,
                    request,
                    &runtime,
                    parameters.as_ref(),
                    &mas_port,
                    spinner_limit,
                )
            }
            .with_context(|| format!("{} hardware request at {address}", family.label()));
            let log = log.and_then(|(mut file, path)| {
                writeln!(file, "Elapsed {:.2} s", stage.elapsed().as_secs_f32())?;
                match &result {
                    Ok(response) => {
                        writeln!(file, "{}\n{:#?}", response.message, response.snapshot)?
                    }
                    Err(error) => writeln!(file, "{error:#}")?,
                }
                Ok(path)
            });
            let _ = send.send((result, log));
            gui.request_repaint();
        });
        self.hardware_task = Some(Task {
            response,
            sent: Instant::now(),
            script,
        });
        Ok(())
    }

    pub(crate) fn poll_hardware(&mut self) {
        let Some(task) = self.hardware_task.as_ref() else {
            return;
        };
        let (result, log) = match task.response.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => (
                Err(anyhow::anyhow!(
                    "The Console hardware worker stopped unexpectedly"
                )),
                Err(anyhow::anyhow!("Hardware log could not be returned")),
            ),
        };
        let task = self.hardware_task.take().unwrap();
        let snapshot = match &result {
            Ok(response) => {
                self.hardware_snapshot =
                    response.fresh.then(|| (response.snapshot, Instant::now()));
                for &(name, value) in &response.lock_calibration {
                    self.hardware_lock_calibration
                        .insert(name.to_owned(), value);
                }
                &response.message
            }
            Err(_) => {
                self.hardware_snapshot = None;
                "Console hardware status is unavailable"
            }
        };
        let elapsed = task.sent.elapsed().as_secs_f32();
        self.hardware_diagnostics = match &result {
            Ok(_) => format!("{snapshot} · {elapsed:.2} s"),
            Err(error) => format!("{snapshot} · {elapsed:.2} s\n{error:#}"),
        };
        match log {
            Ok(path) => self
                .hardware_diagnostics
                .push_str(&format!("\nLog {}", path.display())),
            Err(error) => self
                .hardware_diagnostics
                .push_str(&format!("\nHardware log failed · {error:#}")),
        }
        if let Some((reply, wanted, sethw)) = task.script {
            let values = match result {
                Ok(response) => {
                    self.append_transcript(&response.message);
                    Ok(Some(
                        response.values.into_iter().take(wanted).map(Some).collect(),
                    ))
                }
                Err(error) if wanted == 1 && sethw => {
                    self.data_error(format!("{error:#}"));
                    Ok(Some(vec![Some(Value::Real(0.0))]))
                }
                Err(error) => Err(error),
            };
            let _ = reply.send(values);
        } else if let Err(error) = result {
            self.data_error(format!("{error:#}"));
        }
    }

    pub(crate) fn recent_hardware(&self) -> Option<control::Snapshot> {
        let (snapshot, updated) = self.hardware_snapshot?;
        (updated.elapsed() < Duration::from_secs(60)).then_some(snapshot)
    }
}

fn new_log(family: ConsoleFamily) -> Result<(fs::File, PathBuf)> {
    let directory = crate::instrument::native_acquisition_directory()?.join("logs");
    fs::create_dir_all(&directory)?;
    tempfile::Builder::new()
        .prefix(if family.is_dds() {
            "dds-hardware-"
        } else {
            "inova-hardware-"
        })
        .suffix(".log")
        .tempfile_in(&directory)?
        .keep()
        .context("Create the hardware log")
}
