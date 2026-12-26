// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// Wire values and masks from vwacq/hostAcqStructs.h, acqcmds.h and autoObj.c.
use super::{BROKER_PORT, Channel, FRAME_SIZE, connect_channel, i16_at, i32_at};
use crate::{ddr::ConsoleStatus, fid::Parameters, magic::Value};
use anyhow::{Context, Result, bail, ensure};
use std::{
    net::{Ipv4Addr, SocketAddr},
    path::Path,
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(3);
const IDLE: i16 = 10;
const VT_OFF: i16 = 30_000;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Snapshot {
    pub state: i16,
    pub transients: i32,
    pub fid: i32,
    pub sample_location: i32,
    pub lock_level: i16,
    pub spin_hz: i32,
    pub spin_target: i32,
    pub temp: i16,
    pub temp_target: i16,
    operations: u16,
    flags: u16,
    spin_limit: i32,
    gain: i16,
    lock_gain: i16,
    lock_power: i16,
    lock_phase: i16,
    shim_set: i16,
    shims: [i16; 48],
}

impl Snapshot {
    pub(super) fn decode(frame: &[u8; FRAME_SIZE]) -> Self {
        Self {
            state: i16_at(frame, 78),
            transients: i32_at(frame, 4),
            fid: i32_at(frame, 8),
            sample_location: i32_at(frame, 12),
            lock_level: i16_at(frame, 84),
            spin_hz: i32_at(frame, 36),
            spin_target: i32_at(frame, 32),
            temp: i16_at(frame, 100),
            temp_target: i16_at(frame, 98),
            operations: i16_at(frame, 80) as u16,
            flags: i16_at(frame, 82) as u16,
            spin_limit: i32_at(frame, 40),
            gain: i16_at(frame, 86),
            lock_gain: i16_at(frame, 108),
            lock_power: i16_at(frame, 110),
            lock_phase: i16_at(frame, 112),
            shim_set: i16_at(frame, 210),
            shims: std::array::from_fn(|index| i16_at(frame, 114 + index * 2)),
        }
    }

    pub(crate) fn from_ddr(status: &ConsoleStatus) -> Self {
        // DDR derives lock engagement from the two-state lock mask.
        let mut flags = status.flags as u16 & !2;
        if flags & 0x0c != 0 {
            flags |= 2;
        }
        Self {
            state: status.state,
            fid: status.fid,
            sample_location: status.sample,
            transients: status.transients,
            lock_level: status.lock_level,
            spin_hz: status.spin_actual,
            spin_target: status.spin_target,
            temp: status.vt_actual,
            temp_target: status.vt_target,
            operations: status.operations as u16,
            flags,
            spin_limit: status.spin_limit,
            gain: status.receiver_gain,
            lock_gain: status.lock_gain,
            lock_power: status.lock_power,
            lock_phase: status.lock_phase,
            shim_set: status.shim_set,
            shims: std::array::from_fn(|i| {
                if i < status.shims_low.len() {
                    status.shims_low[i]
                } else {
                    status.shims_high[i - status.shims_low.len()]
                }
            }),
        }
    }

    pub fn lock_state(self) -> &'static str {
        match (self.flags >> 2) & 3 {
            0 => "Off",
            1 => "Locked",
            2 => "Unlocked",
            _ => "Unavailable",
        }
    }

    pub fn sample_detected(self) -> bool {
        self.flags & 0x4000 != 0
    }

    pub fn eject_air(self) -> bool {
        self.flags & 0x40 == 0
    }

    pub fn temp_label(raw: i16) -> String {
        match raw {
            VT_OFF => "Off".into(),
            _ => format!("{:.1} °C", f64::from(raw) / 10.0),
        }
    }

    fn update_spin(&mut self, rotor: &crate::mas::Status) {
        self.spin_hz = rotor.speed;
        self.spin_target = rotor.target;
        self.spin_limit = rotor.limit;
    }

    fn value(self, field: Field) -> f64 {
        match field {
            Field::Lock => f64::from(self.flags & 2 != 0),
            Field::LockLevel => f64::from(self.lock_level),
            Field::LockPower => f64::from(self.lock_power),
            Field::LockGain => f64::from(self.lock_gain),
            Field::LockPhase => f64::from(self.lock_phase),
            Field::Spin => f64::from(self.spin_hz),
            Field::SpinSet => f64::from(self.spin_target),
            Field::Temperature => f64::from(self.temp) / 10.0,
            Field::TemperatureSet => f64::from(self.temp_target) / 10.0,
            Field::ReceiveGain => f64::from(self.gain),
            Field::SampleDetected => f64::from(self.sample_detected()),
            Field::Eject => f64::from(self.eject_air()),
            Field::Shim(index) => f64::from(self.shims[index]),
        }
    }

    fn read_value(self, field: Field) -> f64 {
        match field {
            // acqhwcmd's generic read table returns 0 for eject.
            Field::Eject => 0.0,
            _ => self.value(field),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Lock,
    LockLevel,
    LockPower,
    LockGain,
    LockPhase,
    Spin,
    SpinSet,
    Temperature,
    TemperatureSet,
    ReceiveGain,
    SampleDetected,
    Eject,
    Shim(usize),
}

impl Field {
    fn resolve(name: &str, shim_set: i16) -> Result<Self> {
        Ok(match name {
            "lock" => Self::Lock,
            "locklevel" => Self::LockLevel,
            "lockpower" => Self::LockPower,
            "lockgain" => Self::LockGain,
            "lockphase" => Self::LockPhase,
            "spin" => Self::Spin,
            "spinset" => Self::SpinSet,
            "temp" => Self::Temperature,
            "vt" | "tempset" => Self::TemperatureSet,
            "gain" => Self::ReceiveGain,
            "sampledetected" => Self::SampleDetected,
            "eject" => Self::Eject,
            _ => Self::Shim(shim_index(name, shim_set)?),
        })
    }
}

pub(crate) enum Request {
    Status,
    SampleLocation,
    Read(Vec<String>),
    Set {
        updates: Vec<(String, Value)>,
        confirm: bool,
    },
}

impl Request {
    pub fn description(&self) -> String {
        match self {
            Self::Status => "Status snapshot".into(),
            Self::SampleLocation => "readhw loc".into(),
            Self::Read(names) => format!("readhw {}", names.join(", ")),
            Self::Set { updates, .. } => {
                let fields = updates
                    .iter()
                    .map(|(name, value)| format!("{name}={}", value.display()))
                    .collect::<Vec<_>>();
                format!("sethw {}", fields.join(", "))
            }
        }
    }

    pub fn parse(command: &str, args: &[Value], returns: usize) -> Result<Self> {
        match command {
            "readhw" => {
                if args
                    .first()
                    .is_some_and(|value| value.text().ok() == Some("loc"))
                {
                    return Ok(Self::SampleLocation);
                }
                ensure!(
                    !args.is_empty() && returns <= args.len(),
                    "Usage is readhw('name', …)"
                );
                Ok(Self::Read(
                    args.iter()
                        .map(|value| Ok(value.text()?.to_owned()))
                        .collect::<Result<_>>()?,
                ))
            }
            "sethw" => {
                ensure!(returns <= 1, "sethw returns one completion flag");
                let is_wait_flag = |value: &Value| matches!(value, Value::Text(flag) if matches!(flag.as_str(), "wait" | "nowait"));
                let pairs = if args.first().is_some_and(is_wait_flag) {
                    &args[1..]
                } else if args.last().is_some_and(is_wait_flag) {
                    &args[..args.len() - 1]
                } else {
                    args
                };
                ensure!(
                    !pairs.is_empty() && pairs.len().is_multiple_of(2),
                    "Usage is sethw('name', value, …)"
                );
                let is_nowait =
                    |value: &Value| matches!(value, Value::Text(flag) if flag == "nowait");
                Ok(Self::Set {
                    updates: pairs
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|pair| Ok((pair[0].text()?.to_owned(), pair[1].clone())))
                        .collect::<Result<_>>()?,
                    confirm: !args.first().is_some_and(is_nowait)
                        && !args.last().is_some_and(is_nowait),
                })
            }
            "eject" | "insert" => {
                ensure!(
                    args.is_empty() && returns == 0,
                    "{command} takes no arguments"
                );
                Ok(Self::Set {
                    updates: vec![(
                        "eject".into(),
                        Value::Text(if command == "eject" { "on" } else { "off" }.into()),
                    )],
                    confirm: true,
                })
            }
            _ => unreachable!(),
        }
    }
}

pub(crate) struct Response {
    pub snapshot: Snapshot,
    pub fresh: bool,
    pub message: String,
    pub values: Vec<Value>,
    pub lock_calibration: Vec<(&'static str, f64)>,
}

impl Response {
    fn report_sample_location(&mut self) {
        let location = self.snapshot.sample_location;
        self.message = format!("Sample location is {location}");
        self.values.extend([
            Value::Real(f64::from(location)),
            Value::Real(f64::from(self.snapshot.sample_detected())),
        ]);
    }
}

type ConfirmDds<'a> = Option<&'a dyn Fn(&ConsoleStatus) -> bool>;

pub(crate) fn run_ddr(
    family: &str,
    baseline: ConsoleStatus,
    site: crate::ddr::HardwareSite<'_>,
    request: Request,
    experiment: Option<&Parameters>,
    transmit: impl FnOnce(String, ConfirmDds<'_>, i16, Duration) -> Result<Option<ConsoleStatus>>,
) -> Result<Response> {
    let before = Snapshot::from_ddr(&baseline);
    let mut response = Response {
        snapshot: before,
        fresh: true,
        message: format!(
            "{family} · state {} · status #{}",
            before.state, before.operations
        ),
        values: Vec::new(),
        lock_calibration: Vec::new(),
    };
    match request {
        Request::Status => {}
        Request::SampleLocation => response.report_sample_location(),
        Request::Read(names) => {
            let mut readings = Vec::with_capacity(names.len());
            let set = configured_shim_set(&read_system(site.runtime, false, false)?, before)?;
            for name in names {
                let stored = before.read_value(Field::resolve(&name, set)?);
                let value = Value::Real(stored);
                readings.push(format!("{name} = {}", value.display()));
                response.values.push(value);
            }
            response.message = format!("{family} · {}", readings.join(", "));
        }
        Request::Set { updates, confirm } => {
            ensure!(
                before.state == IDLE,
                "{family} state {} is busy",
                before.state
            );
            let sample_change = updates.iter().any(|(name, _)| name == "eject");
            let timeout = if sample_change {
                // The firmware ramps eject air down in several stages over ten seconds.
                Duration::from_secs(15)
            } else {
                TIMEOUT
            };
            let shim_requested = updates
                .iter()
                .any(|(name, _)| SHIM_NAMES.contains(&name.as_str()));
            let temperature_requested = updates
                .iter()
                .any(|(name, _)| matches!(name.as_str(), "temp" | "vt"));
            let system = read_system(
                site.runtime,
                sample_change || shim_requested || temperature_requested,
                sample_change,
            )?;
            if sample_change {
                ensure!(
                    !updates.iter().any(|(name, _)| name == "spin"),
                    "Change the spinner and sample in separate commands"
                );
                check_manual_sample_site(&system, before)?;
                let globals = site
                    .globals
                    .context("Configure the site VNMR globals for sample handling")?;
                let settings = Parameters::open(globals).with_context(|| {
                    format!("Read spinner configuration at {}", globals.display())
                })?;
                ensure!(
                    settings.text("spintype") == Some("liquids"),
                    "Native MR/DDR sample handling requires the site liquids spinner"
                );
            }
            let set = configured_shim_set(&system, before)?;
            let mut writes = Vec::new();
            let mut proposed_shims = before.shims;
            for (name, value) in updates {
                let field = Field::resolve(&name, set)?;
                ensure!(
                    matches!(
                        field,
                        Field::Lock
                            | Field::LockGain
                            | Field::LockPower
                            | Field::LockPhase
                            | Field::Spin
                            | Field::Temperature
                            | Field::TemperatureSet
                            | Field::Eject
                            | Field::Shim(_)
                    ),
                    "{name} is not a supported {family} write"
                );
                let write = Write::new(
                    field,
                    &value,
                    before,
                    &system,
                    experiment,
                    site.spinner_limit,
                )?;
                if field == Field::LockPower {
                    ensure!(write.expected <= 63.0, "The DDS lock power exceeds 63 dB");
                }
                ensure!(
                    !writes
                        .iter()
                        .any(|previous: &Write| previous.readback == write.readback),
                    "Hardware option {name} sets a target already set in this batch"
                );
                if field == Field::Spin && write.expected > 0.0 {
                    ensure!(
                        !before.eject_air(),
                        "Turn off eject air before setting the spinner speed"
                    );
                }
                if let Field::Shim(index) = field {
                    proposed_shims[index] = write.expected as i16;
                    check_shim_current(&system, set, proposed_shims)?;
                }
                writes.push(write);
            }
            let words = writes
                .iter()
                .flat_map(|write| &write.words)
                .map(ToString::to_string)
                .collect::<Vec<_>>();
            ensure!(
                (1..=30).contains(&words.len()),
                "The MR/DDR XPARSER accepts up to 30 tokens"
            );
            let payload = format!("{},{},", words.len(), words.join(","));
            let readback = |status: &ConsoleStatus| {
                let after = Snapshot::from_ddr(status);
                writes
                    .iter()
                    .all(|write| after.value(write.readback) == write.expected)
            };
            match transmit(
                payload,
                confirm.then_some(&readback),
                baseline.operations,
                timeout,
            )? {
                Some(after) => {
                    response.snapshot = Snapshot::from_ddr(&after);
                    response.message = format!(
                        "{family} confirmed {} hardware change(s) · status #{}",
                        writes.len(),
                        response.snapshot.operations
                    );
                    response.lock_calibration = writes
                        .iter()
                        .filter_map(|write| {
                            write
                                .calibration_name()
                                .map(|name| (name, response.snapshot.value(write.readback)))
                        })
                        .collect();
                }
                None => {
                    response.fresh = false;
                    response.message =
                        format!("Submitted {} {family} hardware change(s)", writes.len());
                }
            }
            response.values.push(Value::Real(1.0));
        }
    }
    Ok(response)
}

pub(crate) fn run(
    address: Ipv4Addr,
    request: Request,
    runtime: &Path,
    experiment: Option<&Parameters>,
    mas_port: &Path,
    spinner_limit: u16,
) -> Result<Response> {
    if let Request::Set { updates, .. } = &request {
        crate::instrument::require_native_simulator(address)?;
        ensure!(
            !updates.iter().any(|(name, _)| {
                matches!(name.as_str(), "masOn" | "masOff")
                    || (name == "spin" && !mas_port.as_os_str().is_empty())
            }),
            "CM MAS hardware writes require qualification on the physical controller"
        );
    }
    run_at(
        SocketAddr::from((address, BROKER_PORT)),
        request,
        runtime,
        experiment,
        (!mas_port.as_os_str().is_empty()).then_some(mas_port),
        spinner_limit,
    )
}

pub(super) fn run_at(
    broker: SocketAddr,
    request: Request,
    runtime: &Path,
    experiment: Option<&Parameters>,
    mas_port: Option<&Path>,
    spinner_limit: u16,
) -> Result<Response> {
    let mut reservation = matches!(request, Request::Set { .. })
        .then(|| super::WriteReservation::acquire(broker))
        .transpose()?;
    let mut channel = connect_channel(broker, 1, TIMEOUT)?;
    let mut alerts = Vec::new();
    let result = run_on_channel(
        &mut channel,
        request,
        runtime,
        experiment,
        mas_port,
        spinner_limit,
        |alert| {
            if alerts.len() < 32 {
                alerts.push(alert);
            }
        },
    );
    if let Some(reservation) = &mut reservation
        && result
            .as_ref()
            .is_err_and(|error| error.is::<super::UnconfirmedCleanup>())
    {
        reservation.waiting_for_cleanup = true;
    }
    if alerts.is_empty() {
        return result;
    }
    let alerts = alerts
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    result
        .map(|mut response| {
            response.message.push('\n');
            response.message.push_str(&alerts);
            response
        })
        .map_err(|error| anyhow::anyhow!("{error:#}\nINOVA {broker}\n{alerts}"))
}

fn run_on_channel(
    channel: &mut Channel,
    request: Request,
    runtime: &Path,
    experiment: Option<&Parameters>,
    mas_port: Option<&Path>,
    spinner_limit: u16,
    mut observe: impl FnMut(super::Alert),
) -> Result<Response> {
    let broker = channel.broker;
    // Establish ordering with the console monitor before requesting a snapshot.
    // Status updates are unsolicited too, so hold the latest counter we saw
    // before issuing the status request.
    let mut cleanup = super::CleanupNotice::default();
    let before = baseline(channel, &mut |alert| {
        cleanup.record(alert);
        observe(alert);
    })
    .context("Read INOVA hardware status");
    if cleanup.pending() && matches!(request, Request::Set { .. }) {
        return Err(super::UnconfirmedCleanup(broker).into());
    }
    let before = before?;
    let mut response = Response {
        snapshot: before,
        fresh: true,
        message: format!(
            "INOVA {broker} · state {} · status #{}",
            before.state, before.operations
        ),
        values: Vec::new(),
        lock_calibration: Vec::new(),
    };
    match request {
        Request::Status => {
            if let Some(port) = mas_port {
                let rotor = crate::mas::run(port, crate::mas::Request::Read)?;
                response.snapshot.update_spin(&rotor);
                response.message.push_str(&format!(" · {}", rotor.report()));
            }
        }
        Request::SampleLocation => response.report_sample_location(),
        Request::Read(names) => {
            if names
                .iter()
                .any(|name| matches!(name.as_str(), "spin" | "spinset"))
                && let Some(port) = mas_port
            {
                let rotor = crate::mas::run(port, crate::mas::Request::Read)?;
                response.snapshot.update_spin(&rotor);
            }
            let system = read_system(runtime, false, false)?;
            let set = configured_shim_set(&system, before)?;
            let mut readings = Vec::with_capacity(names.len());
            for name in names {
                let field = Field::resolve(&name, set)?;
                let value = Value::Real(response.snapshot.read_value(field));
                readings.push(format!("{name} = {}", value.display()));
                response.values.push(value);
            }
            response.message = format!("Read hardware · {}", readings.join(", "));
        }
        Request::Set { updates, confirm } => {
            ensure!(
                before.state == IDLE,
                "INOVA state {} is busy. Hardware changes require idle state {IDLE}.",
                before.state
            );
            let configured_mas = mas_port.is_some() || runtime.join("masport").exists();
            let sample_change = updates.iter().any(|(name, _)| name == "eject");
            if updates.iter().any(|(name, _)| {
                matches!(name.as_str(), "masOn" | "masOff") || (configured_mas && name == "spin")
            }) {
                let port =
                    mas_port.context("Set the CM MAS serial device in Instrument Configuration")?;
                ensure!(
                    updates.len() == 1,
                    "Send the MAS spinner command separately from the INOVA console controls"
                );
                let (name, value) = &updates[0];
                let request = match name.as_str() {
                    "masOn" => crate::mas::Request::Start,
                    "masOff" => crate::mas::Request::Stop,
                    _ => {
                        let hz = value.real()?;
                        ensure!(
                            (0.0..=f64::from(i32::MAX)).contains(&hz) && hz.fract() == 0.0,
                            "Expected a nonnegative whole-number MAS speed"
                        );
                        crate::mas::Request::SetSpeed(hz as i32)
                    }
                };
                let rotor = crate::mas::run(port, request)?;
                response.snapshot.update_spin(&rotor);
                response.message = rotor.report();
                response.values.push(Value::Real(1.0));
                return Ok(response);
            }
            let system = read_system(runtime, true, sample_change)?;
            if sample_change {
                check_manual_sample_site(&system, before)?;
                ensure!(
                    !updates.iter().any(|(name, _)| name == "spin"),
                    "Change the spinner and sample in separate commands"
                );
            }
            if configured_mas && sample_change {
                let port =
                    mas_port.context("Read the MAS rotor speed before changing the sample")?;
                let rotor = crate::mas::run(port, crate::mas::Request::Read)?;
                ensure!(
                    rotor.speed == 0 && rotor.target == 0,
                    "Stop sample spinning before changing the sample"
                );
            }
            let set = configured_shim_set(&system, before)?;
            let mut writes = Vec::new();
            for (name, value) in updates {
                let field = Field::resolve(&name, set)?;
                ensure!(
                    !writes.iter().any(|write: &Write| write.field == field),
                    "Hardware option {name} occurs twice"
                );
                writes.push(Write::new(
                    field,
                    &value,
                    before,
                    &system,
                    experiment,
                    spinner_limit,
                )?);
            }

            let mut shim_values = before.shims;
            for write in &writes {
                if let Field::Shim(index) = write.field {
                    shim_values[index] = write.expected as i16;
                    check_shim_current(&system, set, shim_values)?;
                }
            }
            let mut words: Vec<String> = writes
                .iter()
                .flat_map(|write| &write.words)
                .map(ToString::to_string)
                .collect();
            if confirm {
                words.push("15".into());
            }
            let payload = format!("2\n{},{}\n", words.len(), words.join(","));
            let start = Instant::now();
            channel
                .frame(&payload)
                .context("Send INOVA hardware change")
                .map_err(|error| error.context(super::UnconfirmedCleanup(broker)))?;
            if !confirm {
                response.fresh = false;
                response.message = format!("Submitted {} INOVA hardware change(s)", writes.len());
                response.values.push(Value::Real(1.0));
                return Ok(response);
            }
            let mut readback_cleanup = super::CleanupNotice::default();
            let after = next_snapshot(
                channel,
                start + TIMEOUT,
                Some(before.operations),
                &mut |alert| {
                    readback_cleanup.record(alert);
                    observe(alert);
                },
            )
            .context(
                "INOVA did not acknowledge the hardware request. Read hardware before retrying.",
            );
            let stopped = readback_cleanup.stop.is_some();
            if readback_cleanup.pending() || after.is_err() && !stopped {
                return match after {
                    Ok(_) => Err(super::UnconfirmedCleanup(broker).into()),
                    Err(error) => Err(error.context(super::UnconfirmedCleanup(broker))),
                };
            }
            ensure!(
                !stopped,
                "The INOVA console stopped while applying the hardware request"
            );
            let after = after?;
            for write in &writes {
                let observed = after.value(write.readback);
                ensure!(
                    (observed - write.expected).abs() < 1e-8,
                    "INOVA processed the batch but {:?} read back as {observed}, expected {}. Read hardware before retrying.",
                    write.field,
                    write.expected
                );
                if let Some(global) = write.calibration_name() {
                    response.lock_calibration.push((global, observed));
                }
            }
            response.snapshot = after;
            response.message = format!(
                "INOVA confirmed {} hardware change(s) · status #{}",
                writes.len(),
                after.operations
            );
            response.values.push(Value::Real(1.0));
        }
    }
    Ok(response)
}

fn baseline(channel: &mut Channel, observe: &mut impl FnMut(super::Alert)) -> Result<Snapshot> {
    channel.frame("14\n2\n11")?;
    let deadline = Instant::now() + TIMEOUT;
    let mut operations = None;
    loop {
        let frame = channel
            .read_frame(deadline)
            .context("Wait for INOVA echo")?;
        match i32_at(&frame, 0) {
            2 if i32_at(&frame, 4) == 11 => break,
            3 => operations = Some(Snapshot::decode(&frame).operations),
            _ => {
                if let Some(alert) = super::Alert::decode(&frame) {
                    observe(alert);
                }
            }
        }
    }
    channel.frame("15\n")?;
    next_snapshot(channel, Instant::now() + TIMEOUT, operations, observe)
}

fn next_snapshot(
    channel: &mut Channel,
    deadline: Instant,
    after: Option<u16>,
    observe: &mut impl FnMut(super::Alert),
) -> Result<Snapshot> {
    loop {
        let frame = channel.read_frame(deadline)?;
        if i32_at(&frame, 0) == 3 {
            let snapshot = Snapshot::decode(&frame);
            if after
                .is_none_or(|last| (1..=32767).contains(&snapshot.operations.wrapping_sub(last)))
            {
                return Ok(snapshot);
            }
        } else if let Some(alert) = super::Alert::decode(&frame) {
            observe(alert);
        }
    }
}

struct Write {
    field: Field,
    readback: Field,
    words: Vec<i16>,
    expected: f64,
}

impl Write {
    fn calibration_name(&self) -> Option<&'static str> {
        match self.field {
            Field::LockPower => Some("lockpower"),
            Field::LockGain => Some("lockgain"),
            Field::LockPhase => Some("lockphase"),
            Field::Shim(1) => Some("z0"),
            _ => None,
        }
    }

    fn new(
        field: Field,
        value: &Value,
        status: Snapshot,
        system: &Parameters,
        experiment: Option<&Parameters>,
        spinner_limit: u16,
    ) -> Result<Self> {
        let mut readback = field;
        let (words, expected) = match field {
            Field::Lock => {
                let enable = match value.text()? {
                    "on" => 1,
                    "off" => 0,
                    _ => bail!("Use lock 'on' or 'off'"),
                };
                (vec![1, enable], f64::from(enable))
            }
            Field::LockPower | Field::LockGain | Field::LockPhase => {
                let (opcode, max) = match field {
                    Field::LockPower => (2, 68),
                    Field::LockGain => (3, 48),
                    _ => (4, 360),
                };
                let raw = whole(value, 0, max)?;
                (vec![opcode, raw], f64::from(raw))
            }
            Field::Spin => {
                let raw = whole(value, 0, i16::MAX)?;
                if raw > 0 {
                    let site_limit = experiment
                        .and_then(|params| params.bounds("spin", system))
                        .map(|(_, hi)| hi);
                    ensure!(
                        status.spin_limit > 0 || spinner_limit > 0,
                        "Set a calibrated spinner limit in Instrument Configuration before setting a nonzero speed"
                    );
                    ensure!(
                        (status.spin_limit <= 0 || i32::from(raw) <= status.spin_limit)
                            && (spinner_limit == 0 || raw as u16 <= spinner_limit)
                            && site_limit.is_none_or(|hi| f64::from(raw) <= hi),
                        "The requested speed exceeds the configured spinner limit"
                    );
                }
                readback = Field::SpinSet;
                // Keep the spinner selection already in use by the console.
                (vec![9, raw], f64::from(raw))
            }
            Field::Temperature | Field::TemperatureSet => {
                ensure!(
                    system.number("vttype").is_some_and(|kind| kind > 0.0),
                    "The console configuration has no VT controller"
                );
                ensure!(
                    (status.flags >> 11) & 3 != 3,
                    "The console reports no VT controller"
                );
                let experiment = experiment
                    .context("Open an experiment with calibrated temp and vtc settings")?;
                let cutoff = tenths(
                    experiment
                        .number("vtc")
                        .context("The experiment is missing vtc")?,
                )?;
                let target = if field == Field::TemperatureSet {
                    ensure!(
                        value.text()? == "off",
                        "Use sethw('vt','off') or sethw('temp', degrees)"
                    );
                    VT_OFF
                } else {
                    let (min, max) = experiment
                        .bounds("temp", system)
                        .context("The experiment is missing temperature limits")?;
                    let target = value.real()?;
                    ensure!(
                        (min..=max).contains(&target),
                        "Temperature is outside the experiment's limits ({min} to {max} °C)"
                    );
                    let raw = tenths(target)?;
                    ensure!(raw != VT_OFF, "Use sethw('vt','off') to disable VT");
                    raw
                };
                readback = Field::TemperatureSet;
                (vec![51, target, cutoff], f64::from(target) / 10.0)
            }
            Field::Eject => {
                let (opcode, air) = match value.text()? {
                    "on" => {
                        ensure!(
                            status.spin_hz == 0 && status.spin_target == 0,
                            "Stop sample spinning before ejecting"
                        );
                        (6, true)
                    }
                    "off" => (5, false),
                    "xoff" => (82, false),
                    _ => bail!("Use eject 'on', 'off', or 'xoff'"),
                };
                (vec![opcode], f64::from(air))
            }
            Field::Shim(index) => {
                let min = indexed_number(system, "parmin", 19)
                    .context("Missing INOVA shim DAC minimum (parmin[19])")?;
                let max = indexed_number(system, "parmax", 19)
                    .context("Missing INOVA shim DAC maximum (parmax[19])")?;
                let raw = whole(value, min.ceil() as i16, max.floor() as i16)?;
                (vec![13, index as i16, raw], f64::from(raw))
            }
            _ => bail!("{field:?} is a read-only INOVA hardware value"),
        };
        Ok(Self {
            field,
            readback,
            words,
            expected,
        })
    }
}

fn whole(value: &Value, min: i16, max: i16) -> Result<i16> {
    let number = value.real()?;
    ensure!(
        (f64::from(min)..=f64::from(max)).contains(&number) && number.fract() == 0.0,
        "Expected an integer from {min} to {max}, received {number}"
    );
    Ok(number as i16)
}

fn tenths(value: f64) -> Result<i16> {
    let scaled = (value * 10.0).trunc();
    ensure!(
        (f64::from(i16::MIN)..=f64::from(i16::MAX)).contains(&scaled),
        "Temperature cannot be encoded by the console controller"
    );
    Ok(scaled as i16)
}

fn read_system(runtime: &Path, required: bool, sample_change: bool) -> Result<Parameters> {
    let path = runtime.join("conpar");
    if sample_change {
        Parameters::open_with_unique_numeric_record(&path, "traymax")
    } else if required || path.exists() {
        Parameters::open(&path).with_context(|| {
            format!(
                "Read the INOVA hardware configuration at {}",
                path.display()
            )
        })
    } else {
        Ok(Parameters::default())
    }
}

fn check_manual_sample_site(system: &Parameters, before: Snapshot) -> Result<()> {
    // The legacy eject/insert macros use the upper-barrel gripper for
    // traymax 12/97. Other positive tray sizes can also identify robots.
    ensure!(
        system.is_active("traymax")
            && system
                .values("traymax")
                .is_some_and(|values| values.len() == 1)
            && system.number("traymax") == Some(0.0),
        "Manual sample changes require an active traymax=0 in site conpar. Autosampler or unknown sites need their qualified sample changer workflow."
    );
    ensure!(
        before.spin_hz == 0 && before.spin_target == 0,
        "Stop sample spinning before changing the sample"
    );
    Ok(())
}

fn indexed_number(parameters: &Parameters, name: &str, index: usize) -> Option<f64> {
    parameters
        .values(name)?
        .get(index - 1)?
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite())
}

fn configured_shim_set(system: &Parameters, before: Snapshot) -> Result<i16> {
    let set = system
        .number("shimset")
        .unwrap_or(f64::from(before.shim_set));
    ensure!(
        set.fract() == 0.0 && (0.0..28.0).contains(&set),
        "Unknown INOVA shim set {set}"
    );
    let set = set as i16;
    let mapped = match set {
        23 => 19,
        24 => 17,
        20..=27 => 4,
        _ => set,
    };
    ensure!(
        before.shim_set == set || before.shim_set == mapped,
        "INOVA reports shim set {}, profile specifies {set}",
        before.shim_set
    );
    Ok(set)
}

fn check_shim_current(system: &Parameters, set: i16, values: [i16; 48]) -> Result<()> {
    // Match the transverse current rule in vnmr/acqhwcmd.c. RRI supplies
    // have independent limits. Reject a batch that exceeds a shared supply.
    if matches!(set, 5 | 11 | 16) {
        return Ok(());
    }
    let mut positive = 0;
    let mut negative = 0;
    for (index, raw) in values.into_iter().enumerate().skip(12) {
        if active_shim(index, set) {
            let raw = i32::from(raw);
            positive += raw.max(0);
            negative -= raw.min(0);
        }
    }
    let amps = system.number("shimsetamp").unwrap_or(1.0);
    ensure!(
        amps > 0.0,
        "Invalid shimsetamp in the INOVA system parameters"
    );
    let maximum = (5.0 * 32767.0) / amps.min(1.5);
    ensure!(
        f64::from(positive.max(negative)) <= maximum,
        "The hardware change would exceed the INOVA transverse shim current limit"
    );
    Ok(())
}

// Name and enable tables from vnmr/shims.c.
const SHIM_NAMES: [&str; 48] = [
    "z0f", "z0", "z1", "z1c", "z2", "z2c", "z3", "z4", "z5", "z6", "z7", "z8", "zx3", "zy3", "z4x",
    "z4y", "x1", "y1", "xz", "xy", "x2y2", "yz", "x3", "y3", "yz2", "zx2y2", "xz2", "zxy", "z3x",
    "z3y", "z2x2y2", "z2xy", "z3x2y2", "z3xy", "z2x3", "z2y3", "z3x3", "z3y3", "z5x", "z5y",
    "z4x2y2", "z4xy", "z3c", "z4c", "x4", "y4", "", "",
];

const SHIM_MASK: [[u16; 3]; 28] = [
    [0, 0, 0],
    [0x00fe, 0x00ff, 0],
    [0x01fe, 0x0fff, 0],
    [0x03d6, 0xffff, 0],
    [0xf7d6, 0xffff, 0],
    [0xfffe, 0xffff, 0x0fff],
    [0x01d6, 0x0fff, 0],
    [0x03d6, 0x3fff, 0],
    [0x00d4, 0x0f3f, 0],
    [0xf7d6, 0xffff, 0x33ff],
    [0x01fe, 0x00ff, 0],
    [0x0014, 0x003f, 0],
    [0xf1d6, 0xffff, 0],
    [0xf3d6, 0xffff, 0x00c0],
    [0xf3d6, 0xffff, 0x33c3],
    [0x00d6, 0x0f3f, 0],
    [0x003e, 0x0fff, 0x0c00],
    [0xf3d6, 0xffff, 0],
    [0x0056, 0x0fff, 0],
    [0xf7d6, 0xffff, 0],
    [0xf7d6, 0xffff, 0x00c3],
    [0x31d6, 0xffff, 0],
    [0xf7d6, 0xffff, 0],
    [0xf7d6, 0xffff, 0],
    [0xf3d6, 0xffff, 0],
    [0xf7d6, 0xffff, 0],
    [0xf7d6, 0xffff, 0],
    [0xf7d6, 0xffff, 0],
];

fn active_shim(index: usize, set: i16) -> bool {
    SHIM_MASK[set as usize][index / 16] & (1 << (index % 16)) != 0
}

pub(crate) fn shim_name(index: usize, set: u16) -> Option<&'static str> {
    let name = match (set, index) {
        (12, 14) => "x4",
        (12, 15) => "y4",
        (12, 44 | 45) => "",
        _ => *SHIM_NAMES.get(index)?,
    };
    SHIM_MASK.get(usize::from(set))?;
    (!name.is_empty() && active_shim(index, set as i16)).then_some(name)
}

fn shim_index(name: &str, set: i16) -> Result<usize> {
    let index = match (set, name) {
        (12, "x4") => Some(14),
        (12, "y4") => Some(15),
        (12, "z4x" | "z4y") => None,
        (_, "") => None,
        _ => SHIM_NAMES.iter().position(|&coil| coil == name),
    };
    index
        .filter(|&index| active_shim(index, set))
        .with_context(|| {
            format!("Hardware option {name:?} is unavailable with INOVA shim set {set}")
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Read, Write as _},
        net::{TcpListener, TcpStream},
        thread,
    };

    fn message(input: &mut TcpStream) -> String {
        let mut frame = [0; FRAME_SIZE];
        input.read_exact(&mut frame).unwrap();
        let end = frame.iter().position(|&byte| byte == 0).unwrap();
        assert!(frame[end..].iter().all(|&byte| byte == 0));
        String::from_utf8(frame[..end].into()).unwrap()
    }

    fn status(counter: u16, state: i16, values: &[(usize, i16)]) -> [u8; FRAME_SIZE] {
        let mut frame = [0; FRAME_SIZE];
        frame[..4].copy_from_slice(&3_i32.to_be_bytes());
        frame[78..80].copy_from_slice(&state.to_be_bytes());
        frame[80..82].copy_from_slice(&counter.to_be_bytes());
        frame[210..212].copy_from_slice(&9_i16.to_be_bytes());
        for &(offset, value) in values {
            frame[offset..offset + 2].copy_from_slice(&value.to_be_bytes());
        }
        frame
    }

    fn console(
        initial: [u8; FRAME_SIZE],
        requests: Vec<(&'static str, [u8; FRAME_SIZE])>,
    ) -> (SocketAddr, thread::JoinHandle<()>) {
        console_with_notices(initial, requests, &[(14, 201)], &[(14, 201)])
    }

    fn console_with_notices(
        initial: [u8; FRAME_SIZE],
        requests: Vec<(&'static str, [u8; FRAME_SIZE])>,
        baseline_notices: &'static [(i32, i32)],
        readback_notices: &'static [(i32, i32)],
    ) -> (SocketAddr, thread::JoinHandle<()>) {
        let bind = || TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let broker = bind();
        let address = broker.local_addr().unwrap();
        let commands = bind();
        let updates = bind();
        let console = thread::spawn(move || {
            let (mut broker, _) = broker.accept().unwrap();
            let mut request = [0; 4];
            broker.read_exact(&mut request).unwrap();
            assert_eq!(&request, b"1,1\0");
            write!(
                broker,
                "1,5,{},{}\0",
                commands.local_addr().unwrap().port(),
                updates.local_addr().unwrap().port()
            )
            .unwrap();
            let mut output = updates.accept().unwrap().0;
            let mut input = commands.accept().unwrap().0;
            input.set_read_timeout(Some(TIMEOUT)).unwrap();

            assert_eq!(message(&mut input), "14\n2\n11");
            let mut warning = [0; FRAME_SIZE];
            warning[0..4].copy_from_slice(&2_i32.to_be_bytes());
            warning[4..8].copy_from_slice(&14_i32.to_be_bytes());
            warning[8..12].copy_from_slice(&107_i32.to_be_bytes());
            output.write_all(&warning[..5]).unwrap();
            output.write_all(&warning[5..]).unwrap();
            output.write_all(&initial).unwrap();
            let mut echo = [0; FRAME_SIZE];
            echo[..4].copy_from_slice(&2_i32.to_be_bytes());
            echo[4..8].copy_from_slice(&11_i32.to_be_bytes());
            output.write_all(&echo).unwrap();
            for (expected, reply) in requests {
                assert_eq!(message(&mut input), expected);
                output.write_all(&initial).unwrap();
                let notices = if expected.starts_with("2\n") {
                    readback_notices
                } else {
                    baseline_notices
                };
                for (done, event) in notices {
                    warning[4..8].copy_from_slice(&done.to_be_bytes());
                    warning[8..12].copy_from_slice(&event.to_be_bytes());
                    output.write_all(&warning).unwrap();
                }
                output.write_all(&reply[..50]).unwrap();
                output.write_all(&reply[50..]).unwrap();
            }
            assert_eq!(input.read(&mut request).unwrap(), 0);
        });
        (address, console)
    }

    fn text(value: &str) -> Value {
        Value::Text(value.to_owned())
    }

    #[test]
    fn inova_sample_location_and_eject_reads_use_legacy_return_values() {
        let runtime = tempfile::tempdir().unwrap();
        let initial = status(0, IDLE, &[]);
        let mut before = status(1, IDLE, &[(82, 0x4000)]);
        before[12..16].copy_from_slice(&(-99_i32).to_be_bytes());
        let (address, simulator) = console(initial, vec![("15\n", before)]);
        let request = Request::parse("readhw", &[text("loc"), text("eject")], 3).unwrap();
        let response = run_at(address, request, runtime.path(), None, None, 0).unwrap();
        assert!(response.message.starts_with("Sample location is -99"));
        assert_eq!(response.values, [Value::Real(-99.0), Value::Real(1.0)]);
        assert!(response.snapshot.eject_air());
        simulator.join().unwrap();

        let (address, simulator) = console(initial, vec![("15\n", before)]);
        let request =
            Request::parse("readhw", &[text("eject"), text("sampledetected")], 2).unwrap();
        let response = run_at(address, request, runtime.path(), None, None, 0).unwrap();
        assert_eq!(response.values, [Value::Real(0.0), Value::Real(1.0)]);
        assert!(response.snapshot.eject_air());
        simulator.join().unwrap();
    }

    #[test]
    fn autosampler_sample_changes_do_not_send_hardware_commands() {
        let runtime = tempfile::tempdir().unwrap();
        let conpar = runtime.path().join("conpar");
        let globals = runtime.path().join("global");
        std::fs::write(
            &globals,
            "spintype 2 2 0 0 0 1 1 0 1 64\n1 \"liquids\"\n0\n",
        )
        .unwrap();
        let initial = status(0, IDLE, &[]);
        let before = status(1, IDLE, &[(82, 0x4040)]);
        std::fs::write(&conpar, "traymax 7 1 768 0 1 2 1 1 1 64\n1 12\n0\n").unwrap();
        let (address, simulator) = console(initial, vec![("15\n", before)]);
        let request = Request::parse("eject", &[], 0).unwrap();
        let error = run_at(address, request, runtime.path(), None, None, 0)
            .err()
            .unwrap();
        assert!(format!("{error:#}").contains("traymax=0"), "{error:#}");
        simulator.join().unwrap();

        for record in [
            "",
            "traymax 7 1 768 0 1 2 1 1 0 64\n1 0\n0\n",
            "traymax 7 1 768 0 1 2 1 1 1 64\n1 12\n0\n",
            "traymax 7 1 768 0 1 2 1 1 1 64\n1 97\n0\n",
            "traymax 7 1 768 0 1 2 1 1 1 64\n1 768\n0\n",
            "traymax 2 2 16 0 0 2 1 1 1 64\n1 \"0\"\n0\n",
            "traymax 7 1 768 0 1 2 1 1 1 64\n1 12\n0\ntraymax 7 1 768 0 1 2 1 1 0 64\n1 0\n0\n",
        ] {
            std::fs::write(&conpar, record).unwrap();
            let baseline = || ConsoleStatus {
                state: IDLE,
                flags: 0x4040,
                ..ConsoleStatus::default()
            };
            for command in ["eject", "insert"] {
                let error = run_ddr(
                    "400-MR",
                    baseline(),
                    crate::ddr::HardwareSite {
                        runtime: runtime.path(),
                        globals: Some(&globals),
                        spinner_limit: 30,
                    },
                    Request::parse(command, &[], 0).unwrap(),
                    None,
                    |_, _, _, _| panic!("A non-manual site must never publish XPARSER"),
                )
                .err()
                .unwrap();
                assert!(
                    format!("{error:#}").contains("traymax=0")
                        || format!("{error:#}").contains("duplicated VNMR parameter")
                        || format!("{error:#}").contains("must be numeric"),
                    "{record:?}: {error:#}"
                );
            }
        }
    }

    #[test]
    fn dds_manual_insert_nowait_and_confirmation_timeout_do_not_retry() {
        let runtime = tempfile::tempdir().unwrap();
        std::fs::write(
            runtime.path().join("conpar"),
            "traymax 7 1 768 0 1 2 1 1 1 64\n1 0\n0\n",
        )
        .unwrap();
        let globals = runtime.path().join("global");
        std::fs::write(
            &globals,
            "spintype 2 2 0 0 0 1 1 0 1 64\n1 \"liquids\"\n0\n",
        )
        .unwrap();
        let baseline = || ConsoleStatus {
            state: IDLE,
            flags: 0,
            operations: 27,
            ..ConsoleStatus::default()
        };
        let site = || crate::ddr::HardwareSite {
            runtime: runtime.path(),
            globals: Some(&globals),
            spinner_limit: 30,
        };
        let request =
            Request::parse("sethw", &[text("eject"), text("off"), text("nowait")], 1).unwrap();
        let response = run_ddr(
            "400-MR",
            baseline(),
            site(),
            request,
            None,
            |payload, confirm, previous, _| {
                assert_eq!(payload, "1,5,");
                assert_eq!(previous, 27);
                assert!(confirm.is_none());
                Ok(None)
            },
        )
        .unwrap();
        assert!(!response.fresh);
        assert_eq!(response.values, [Value::Real(1.0)]);

        let request = Request::parse("insert", &[], 0).unwrap();
        let error = run_ddr(
            "400-MR",
            baseline(),
            site(),
            request,
            None,
            |payload, confirm, previous, timeout| {
                assert_eq!(payload, "1,5,");
                assert_eq!(previous, 27);
                assert_eq!(timeout, Duration::from_secs(15));
                assert!(!confirm.unwrap()(&baseline()));
                bail!("Firmware confirmation timed out");
            },
        )
        .err()
        .unwrap();
        assert!(error.to_string().contains("confirmation timed out"));
    }

    #[test]
    fn inova_control_checks_counter_rollover_and_named_shim_readback() {
        let initial = status(u16::MAX - 1, IDLE, &[(82, 0x4040), (110, 31)]);
        let before = status(u16::MAX, IDLE, &[(82, 0x4040), (110, 31)]);
        let after = status(0, IDLE, &[(82, 0x4046), (110, 31), (118, -246)]);
        let (address, simulator) = console(
            initial,
            vec![("15\n", before), ("2\n6,1,1,13,2,-246,15\n", after)],
        );
        let request = Request::parse(
            "sethw",
            &[
                text("lock"),
                text("on"),
                text("z1"),
                Value::Real(-246.0),
                text("wait"),
            ],
            1,
        )
        .unwrap();
        let runtime = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/inova");
        let result = run_at(address, request, &runtime, None, None, 0).unwrap();
        assert!(result.message.contains("warning (done 14, event 107)"));
        assert!(result.message.contains("warning (done 14, event 201)"));
        assert_eq!(result.snapshot.lock_state(), "Locked");
        assert!(result.snapshot.sample_detected());
        assert!(!result.snapshot.eject_air());
        assert_eq!(result.snapshot.shims[2], -246);
        assert_eq!(result.values, [Value::Real(1.0)]);
        simulator.join().unwrap();
    }

    #[test]
    fn inova_control_reads_actual_values_and_rejects_busy_writes() {
        let initial = status(0, 20, &[]);
        let before = status(1, 20, &[(82, 0x4046), (100, 253), (110, 31), (118, -12)]);
        let runtime = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/inova");
        let (address, simulator) = console(initial, vec![("15\n", before)]);
        let request =
            Request::parse("readhw", &[text("temp"), text("lockpower"), text("z1")], 3).unwrap();
        let result = run_at(address, request, &runtime, None, None, 0).unwrap();
        assert_eq!(
            result.values,
            [Value::Real(25.3), Value::Real(31.0), Value::Real(-12.0)]
        );
        simulator.join().unwrap();

        let (address, simulator) = console(initial, vec![("15\n", before)]);
        let request = Request::parse("eject", &[], 0).unwrap();
        let error = run_at(address, request, &runtime, None, None, 0)
            .err()
            .unwrap();
        assert!(error.to_string().contains("state 20 is busy"));
        simulator.join().unwrap();
    }

    #[test]
    fn inova_lock_power_accepts_the_68_db_firmware_limit() {
        let initial = status(0, IDLE, &[]);
        let before = status(1, IDLE, &[(110, 31)]);
        let after = status(2, IDLE, &[(110, 68)]);
        let runtime = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/inova");
        let request =
            |power| Request::parse("sethw", &[text("lockpower"), Value::Real(power)], 1).unwrap();
        let (address, simulator) =
            console(initial, vec![("15\n", before), ("2\n3,2,68,15\n", after)]);
        let result = run_at(address, request(68.0), &runtime, None, None, 0).unwrap();
        assert_eq!(result.lock_calibration, [("lockpower", 68.0)]);
        simulator.join().unwrap();

        let (address, simulator) = console(initial, vec![("15\n", before)]);
        let error = run_at(address, request(69.0), &runtime, None, None, 0)
            .err()
            .unwrap();
        assert!(
            format!("{error:#}").contains("integer from 0 to 68"),
            "{error:#}"
        );
        simulator.join().unwrap();
    }

    #[test]
    fn confirmed_write_holds_the_console_when_a_fault_precedes_matching_readback() {
        let initial = status(0, IDLE, &[]);
        let before = status(1, IDLE, &[(82, 0x4040), (110, 31)]);
        let after = status(2, IDLE, &[(82, 0x4040), (110, 34)]);
        let runtime = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/inova");
        let (address, simulator) = console_with_notices(
            initial,
            vec![("15\n", before), ("2\n3,2,34,15\n", after)],
            &[(14, 201)],
            &[(15, 201)],
        );
        let request =
            || Request::parse("sethw", &[text("lockpower"), Value::Real(34.0)], 0).unwrap();
        let first = run_at(address, request(), &runtime, None, None, 0)
            .err()
            .unwrap();
        assert!(
            format!("{first:#}").contains("waiting for firmware cleanup"),
            "{first:#}"
        );
        let retry = run_at(address, request(), &runtime, None, None, 0)
            .err()
            .unwrap();
        assert!(
            format!("{retry:#}").contains("waiting for firmware cleanup"),
            "{retry:#}"
        );
        simulator.join().unwrap();
        super::super::WRITE_RESERVATIONS
            .lock()
            .unwrap()
            .remove(&address);
    }

    #[test]
    fn one_ready_cannot_release_two_stops_during_preflight_or_readback() {
        let initial = status(0, IDLE, &[]);
        let before = status(1, IDLE, &[(82, 0x4040), (110, 31)]);
        let after = status(2, IDLE, &[(82, 0x4040), (110, 34)]);
        let runtime = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/inova");
        const OUTSTANDING: &[(i32, i32)] = &[(15, 201), (16, 16), (90, 0)];
        for during_baseline in [true, false] {
            let mut requests = vec![("15\n", before)];
            let (baseline_notices, readback_notices) = if during_baseline {
                (OUTSTANDING, &[][..])
            } else {
                requests.push(("2\n3,2,34,15\n", after));
                (&[][..], OUTSTANDING)
            };
            let (address, simulator) =
                console_with_notices(initial, requests, baseline_notices, readback_notices);
            for _ in 0..2 {
                let request =
                    Request::parse("sethw", &[text("lockpower"), Value::Real(34.0)], 0).unwrap();
                let error = run_at(address, request, &runtime, None, None, 0)
                    .err()
                    .unwrap();
                assert!(
                    format!("{error:#}").contains("waiting for firmware cleanup"),
                    "{error:#}"
                );
            }
            simulator.join().unwrap();
            super::super::WRITE_RESERVATIONS
                .lock()
                .unwrap()
                .remove(&address);
        }
    }

    #[test]
    fn inova_control_refuses_a_mismatched_readback_and_limits() {
        let initial = status(0, IDLE, &[]);
        let before = status(1, IDLE, &[(82, 0x4040), (110, 31)]);
        let after = status(2, IDLE, &[(82, 0x4040), (110, 31)]);
        let runtime = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/inova");
        let (address, simulator) =
            console(initial, vec![("15\n", before), ("2\n3,2,34,15\n", after)]);
        let request = Request::parse("sethw", &[text("lockpower"), Value::Real(34.0)], 0).unwrap();
        let error = run_at(address, request, &runtime, None, None, 0)
            .err()
            .unwrap();
        assert!(error.to_string().contains("read back as 31, expected 34"));
        simulator.join().unwrap();

        let (address, simulator) = console(initial, vec![("15\n", before)]);
        let request = Request::parse("sethw", &[text("spin"), Value::Real(12_000.0)], 0).unwrap();
        let error = run_at(address, request, &runtime, None, None, 0)
            .err()
            .unwrap();
        assert!(error.to_string().contains("spinner limit"));
        simulator.join().unwrap();
    }
}
