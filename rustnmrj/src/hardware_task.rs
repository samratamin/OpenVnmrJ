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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        Profile,
        ddr::{ConsoleStatus, HardwareSite},
    };
    use std::{collections::BTreeMap, path::Path};

    #[test]
    fn confirmed_dds_calibration_reaches_the_native_go_experiment() {
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        let runtime = fixtures.join("inova");
        let globals = fixtures.join("ddr/global");
        let profile = Profile {
            console: ConsoleFamily::Mr,
            runtime: runtime.clone(),
            inova_globals: globals.clone(),
            ..Profile::default()
        };
        let mut app = App::with_profile(profile, Default::default());
        let baseline = || ConsoleStatus {
            state: 10,
            operations: 4,
            shim_set: 9,
            ..ConsoleStatus::default()
        };
        let site = || HardwareSite {
            runtime: &runtime,
            globals: Some(&globals),
            spinner_limit: 0,
        };
        let expected = [
            ("lockpower", 63.0),
            ("lockgain", 22.0),
            ("lockphase", 6.0),
            ("z0", -825.0),
        ];
        let request = Request::Set {
            updates: expected
                .iter()
                .map(|(name, value)| (name.to_string(), Value::Real(*value)))
                .collect(),
            confirm: true,
        };
        let response = control::run_ddr(
            "400-MR",
            baseline(),
            site(),
            request,
            None,
            |payload, confirm, previous, _| {
                assert_eq!(previous, 4);
                assert_eq!(payload, "9,2,63,3,22,4,6,13,1,-825,");
                let confirm = confirm.unwrap();
                let mut next = ConsoleStatus {
                    operations: 5,
                    lock_power: 63,
                    lock_gain: 22,
                    lock_phase: 6,
                    ..baseline()
                };
                assert!(!confirm(&next), "The outgoing z0 must be confirmed as well");
                next.shims_low[1] = -825;
                assert!(confirm(&next));
                Ok(Some(next))
            },
        )
        .unwrap();
        assert_eq!(response.lock_calibration, expected);
        let (send, response_channel) = mpsc::channel();
        let logfile = tempfile::NamedTempFile::new().unwrap();
        send.send((Ok(response), Ok(logfile.path().to_owned())))
            .unwrap();
        app.hardware_task = Some(Task {
            response: response_channel,
            sent: Instant::now(),
            script: None,
        });
        app.poll_hardware();
        assert!(app.hardware_task.is_none());
        let procpar = fixtures.join("ddr/400mr-s2pul.par/procpar");
        let next = app
            .dds_experiment(procpar.clone(), BTreeMap::new())
            .unwrap();
        assert_eq!(next.procpar, procpar);
        assert_eq!(next.globals, globals);
        assert_eq!(
            next.lock_calibration,
            expected
                .into_iter()
                .map(|(name, value)| (name.to_owned(), value))
                .collect::<BTreeMap<_, _>>()
        );

        let over_limit = Request::Set {
            updates: vec![("lockpower".to_owned(), Value::Real(64.0))],
            confirm: true,
        };
        let error = control::run_ddr(
            "400-MR",
            baseline(),
            site(),
            over_limit,
            None,
            |_, _, _, _| {
                panic!("DDS lock power above 63 dB must be rejected before XPARSER");
            },
        )
        .err()
        .unwrap();
        assert!(error.to_string().contains("DDS lock power exceeds 63 dB"));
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
