// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// Native workstation endpoint for the DDR firmware family, including 400-MR.
mod acquisition;
pub(crate) use acquisition::{
    DdsExperiment, PboxRsnob, PhasePulse, coherent_train_details, delay_ticks, dumbo_fine_phases,
    dumbo_fourier_phases, editable_parameter, homonuclear_duration, inspect as inspect_bundle,
    inspect_dds_site, inspect_mr_experiment, quadrupolar_sequence, quadrupolar_whole_echo,
    run as acquire, run_dds_experiment,
};
mod wire;
pub(crate) use wire::ConsoleStatus;

use anyhow::{Context, Result, ensure};
use rustdds::{
    DomainParticipant, DomainParticipantBuilder, DomainParticipantStatusEvent, GUID, QosPolicies,
    QosPolicyBuilder, RTPSEntity, StatusEvented, TopicKind,
    no_key::{DataReader, DataWriter},
    policy::{History, Reliability},
    serialization::{CDRDeserializerAdapter, CDRSerializerAdapter},
};
use std::{
    net::Ipv4Addr,
    path::Path,
    thread,
    time::{Duration, Instant},
};
use wire::MonitorCommand;

type Reader<T> = DataReader<T, CDRDeserializerAdapter<T>>;
type Writer<T> = DataWriter<T, CDRSerializerAdapter<T, byteorder::LittleEndian>>;

const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(8);
// Allow a complete ten-second participant announcement cycle on startup.
const INITIAL_DISCOVERY_TIMEOUT: Duration = Duration::from_secs(15);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(3);
const POLL: Duration = Duration::from_millis(20);

fn participant(domain: u16, interface: Ipv4Addr) -> Result<DomainParticipant> {
    DomainParticipantBuilder::new(domain)
        .with_only_networks([interface])
        .same_host_loopback(interface.is_loopback())
        .build()
        .map_err(|error| anyhow::anyhow!("Open DDS domain {domain} on {interface}: {error}"))
}

fn reliable() -> QosPolicies {
    QosPolicyBuilder::new()
        .reliability(Reliability::Reliable {
            max_blocking_time: rustdds::Duration::from_secs(1),
        })
        .history(History::KeepLast { depth: 32 })
        .build()
}

fn best_effort() -> QosPolicies {
    QosPolicyBuilder::new()
        .reliability(Reliability::BestEffort)
        .history(History::KeepLast { depth: 16 })
        .build()
}

struct Monitor {
    domain: DomainParticipant,
    commands: Writer<MonitorCommand>,
    replies: Reader<MonitorCommand>,
    status: Reader<ConsoleStatus>,
    discovery: rustdds::DomainParticipantStatusListener,
    command_readers: std::collections::BTreeSet<GUID>,
    status_writers: std::collections::BTreeSet<GUID>,
    topics: std::collections::BTreeMap<String, String>,
    endpoints: acquisition::EndpointMatches,
}

impl Monitor {
    fn open(domain: DomainParticipant) -> Result<Self> {
        let command_qos = reliable();
        let status_qos = best_effort();
        let discovery = domain.status_listener();
        let subscriber = domain.create_subscriber(&QosPolicyBuilder::new().build())?;
        let publisher = domain.create_publisher(&command_qos)?;
        let command_topic = domain.create_topic(
            wire::HOST_COMMAND.into(),
            "Monitor_Cmd".into(),
            &command_qos,
            TopicKind::NoKey,
        )?;
        let reply_topic = domain.create_topic(
            wire::CONSOLE_COMMAND.into(),
            "Monitor_Cmd".into(),
            &command_qos,
            TopicKind::NoKey,
        )?;
        let status_topic = domain.create_topic(
            wire::CONSOLE_STATUS.into(),
            "Console_Stat".into(),
            &status_qos,
            TopicKind::NoKey,
        )?;
        Ok(Self {
            commands: publisher
                .create_datawriter_no_key_cdr(&command_topic, Some(command_qos.clone()))?,
            replies: subscriber.create_datareader_no_key_cdr(&reply_topic, Some(command_qos))?,
            status: subscriber.create_datareader_no_key_cdr(&status_topic, Some(status_qos))?,
            domain,
            discovery,
            command_readers: Default::default(),
            status_writers: Default::default(),
            topics: Default::default(),
            endpoints: Default::default(),
        })
    }

    fn send(&self, command: MonitorCommand) -> Result<()> {
        let code = command.cmd;
        self.commands
            .write(command, None)
            .map_err(|error| anyhow::anyhow!("Publish DDS command {code}: {error}"))
    }

    fn poll_discovery(&mut self) {
        while let Some(event) = self.discovery.try_recv_status() {
            self.endpoints.event(&event);
            match event {
                DomainParticipantStatusEvent::ReaderDetected { reader: endpoint }
                | DomainParticipantStatusEvent::WriterDetected { writer: endpoint }
                    if self.topics.len() < 64
                        && endpoint.guid.prefix != self.domain.guid().prefix
                        && !endpoint.topic_name.starts_with("DCPS") =>
                {
                    self.topics.insert(endpoint.topic_name, endpoint.type_name);
                }
                DomainParticipantStatusEvent::RemoteReaderMatched {
                    local_writer,
                    remote_reader,
                } if local_writer == self.commands.guid() => {
                    self.command_readers.insert(remote_reader);
                }
                DomainParticipantStatusEvent::RemoteWriterMatched {
                    local_reader,
                    remote_writer,
                } if local_reader == self.status.guid() => {
                    self.status_writers.insert(remote_writer);
                }
                DomainParticipantStatusEvent::ReaderLost { guid, .. } => {
                    self.command_readers.remove(&guid);
                }
                DomainParticipantStatusEvent::WriterLost { guid, .. } => {
                    self.status_writers.remove(&guid);
                }
                DomainParticipantStatusEvent::ParticipantLost { id, .. } => {
                    self.command_readers.retain(|guid| guid.prefix != id);
                    self.status_writers.retain(|guid| guid.prefix != id);
                }
                _ => {}
            }
        }
    }

    fn initial_status(&mut self) -> Result<(GUID, ConsoleStatus)> {
        let deadline = Instant::now() + INITIAL_DISCOVERY_TIMEOUT;
        match self.request_status(deadline, |_| true)? {
            Some(status) => Ok(status),
            None => {
                let topics = self
                    .topics
                    .iter()
                    .map(|(name, ty)| format!("{name} ({ty})"))
                    .collect::<Vec<_>>()
                    .join(", ");
                anyhow::bail!(
                    "No Console_Stat reply on DDS domain {} after {} s. Matched command readers {}, matched status writers {}. Remote topics: {}",
                    self.domain.domain_id(),
                    INITIAL_DISCOVERY_TIMEOUT.as_secs(),
                    self.command_readers.len(),
                    self.status_writers.len(),
                    if topics.is_empty() { "none" } else { &topics },
                )
            }
        }
    }

    fn request_status(
        &mut self,
        deadline: Instant,
        accepts: impl Fn(&(GUID, ConsoleStatus)) -> bool,
    ) -> Result<Option<(GUID, ConsoleStatus)>> {
        let mut next_request = Instant::now();
        while Instant::now() < deadline {
            self.poll_discovery();
            if !self.command_readers.is_empty() && Instant::now() >= next_request {
                self.send(MonitorCommand::new(wire::GETSTATBLOCK))?;
                next_request = Instant::now() + Duration::from_millis(400);
            }
            if let Some(sample) = self.status.take_next_sample()? {
                let writer = sample.sample_info().publication_handle();
                let status = sample.into_value();
                ensure!(
                    status.data_type == 3,
                    "Unexpected DDR Console_Stat data type {}",
                    status.data_type
                );
                let received = (writer, status);
                if accepts(&received) {
                    return Ok(Some(received));
                }
            } else {
                thread::sleep(POLL);
            }
        }
        Ok(None)
    }

    fn verify_master(&mut self, status_writer: GUID) -> Result<()> {
        self.poll_discovery();
        ensure!(
            self.command_readers.len() == 1
                && self
                    .command_readers
                    .iter()
                    .all(|reader| reader.prefix == status_writer.prefix)
                && self.status_writers.len() == 1
                && self.status_writers.contains(&status_writer),
            "Hardware changes require a single MR/DDR master on the configured console network"
        );
        Ok(())
    }

    fn middleware_version(&mut self, status_writer: GUID) -> Result<Option<String>> {
        let deadline = Instant::now() + REQUEST_TIMEOUT;
        let mut next_request = Instant::now();
        while Instant::now() < deadline {
            if Instant::now() >= next_request {
                self.send(MonitorCommand::new(wire::NDDS_VER_QUERY))?;
                next_request = Instant::now() + Duration::from_millis(400);
            }
            if let Some(sample) = self.replies.take_next_sample()? {
                if sample.sample_info().publication_handle().prefix != status_writer.prefix {
                    continue;
                }
                let reply = sample.into_value();
                if reply.cmd == wire::NDDS_VER_QUERY && reply.arg1 == 1 && !reply.msgstr.is_empty()
                {
                    return Ok(Some(reply.msgstr));
                }
            } else {
                thread::sleep(POLL);
            }
        }
        Ok(None)
    }
}

pub(crate) fn diagnose(
    interface: Ipv4Addr,
    expected: Option<crate::instrument::ConsoleFamily>,
) -> Result<String> {
    diagnose_in_domain(0, interface, expected)
}

fn diagnose_in_domain(
    domain: u16,
    interface: Ipv4Addr,
    expected: Option<crate::instrument::ConsoleFamily>,
) -> Result<String> {
    let mut monitor = Monitor::open(participant(domain, interface)?)?;
    let (status_writer, status) = monitor
        .initial_status()
        .with_context(|| format!("Discover the MR/DDR firmware on {interface}"))?;
    let family = status
        .family()
        .with_context(|| format!("Unknown DDR console ID {}", status.console_id))?;
    ensure!(
        expected.is_none_or(|family| status.family() == Some(family)),
        "Firmware reports {} (console ID {})",
        family.label(),
        status.console_id
    );
    let probe = status.probe();
    let mut report = format!(
        "{} firmware · DDS domain {domain} on {interface}\nState {} · FID {} · completed transients {}\nLock level {} · spin {} Hz (target {} Hz) · VT {} °C",
        family.label(),
        status.state,
        status.fid,
        status.transients,
        status.lock_level,
        status.spin_actual,
        status.spin_target,
        f64::from(status.vt_actual) / 10.0,
    );
    if !probe.is_empty() {
        report.push_str(&format!("\nProbe {probe}"));
    }
    match monitor.middleware_version(status_writer)? {
        Some(version) => report.push_str(&format!("\nConsole DDS version {version}")),
        None => report.push_str("\nConsole DDS version query did not reply"),
    }
    Ok(report)
}

pub(crate) struct HardwareSite<'a> {
    pub runtime: &'a Path,
    pub globals: Option<&'a Path>,
    pub spinner_limit: u16,
}

pub(crate) fn hardware(
    interface: Ipv4Addr,
    expected: crate::instrument::ConsoleFamily,
    site: HardwareSite<'_>,
    request: crate::inova::control::Request,
    experiment: Option<&crate::fid::Parameters>,
) -> Result<crate::inova::control::Response> {
    if matches!(request, crate::inova::control::Request::Set { .. }) {
        crate::instrument::require_native_simulator(interface)?;
    }
    hardware_in_domain(0, interface, expected, site, request, experiment)
}

fn hardware_in_domain(
    domain: u16,
    interface: Ipv4Addr,
    expected: crate::instrument::ConsoleFamily,
    site: HardwareSite<'_>,
    request: crate::inova::control::Request,
    experiment: Option<&crate::fid::Parameters>,
) -> Result<crate::inova::control::Response> {
    let mut monitor = Monitor::open(participant(domain, interface)?)?;
    let (master, status) = monitor.initial_status()?;
    ensure!(
        status.family() == Some(expected),
        "Expected {} firmware, received DDR console ID {}",
        expected.label(),
        status.console_id
    );
    let family = expected.label();
    let console_id = status.console_id;
    crate::inova::control::run_ddr(
        family,
        status,
        site,
        request,
        experiment,
        |payload, confirmed, previous: i16, timeout| {
            monitor.verify_master(master)?;
            monitor.send(MonitorCommand {
                msgstr: payload,
                ..MonitorCommand::new(wire::XPARSER)
            })?;
            let Some(confirmed) = confirmed else {
                return Ok(None);
            };
            let result = monitor.request_status(Instant::now() + timeout, |(writer, status)| {
                // Status polling and the firmware's XPARSER task run separately.
                *writer == master
                    && status.console_id == console_id
                    && status.operations != previous
                    && confirmed(status)
            })?;
            result
                .map(|(_, status)| Some(status))
                .with_context(|| format!("The MR/DDR firmware did not confirm the hardware settings in {} s. Read hardware before retrying.", timeout.as_secs()))
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::instrument::ConsoleFamily;

    #[test]
    fn mr_monitor_uses_the_ddr_console_topics_over_real_rtps() {
        let domain = 116;
        let host = Ipv4Addr::LOCALHOST;
        let console = participant(domain, host).unwrap();
        let command_qos = reliable();
        let status_qos = best_effort();
        let subscriber = console
            .create_subscriber(&QosPolicyBuilder::new().build())
            .unwrap();
        let publisher = console
            .create_publisher(&QosPolicyBuilder::new().build())
            .unwrap();
        let commands = console
            .create_topic(
                "h/master/cmdstrm".into(),
                "Monitor_Cmd".into(),
                &command_qos,
                TopicKind::NoKey,
            )
            .unwrap();
        let replies = console
            .create_topic(
                "master/h/cmdstrm".into(),
                "Monitor_Cmd".into(),
                &command_qos,
                TopicKind::NoKey,
            )
            .unwrap();
        let status = console
            .create_topic(
                "master/h/constat".into(),
                "Console_Stat".into(),
                &status_qos,
                TopicKind::NoKey,
            )
            .unwrap();
        let mut command_reader = subscriber
            .create_datareader_no_key_cdr::<MonitorCommand>(&commands, None)
            .unwrap();
        let reply_writer = publisher
            .create_datawriter_no_key_cdr::<MonitorCommand>(&replies, None)
            .unwrap();
        let status_writer = publisher
            .create_datawriter_no_key_cdr::<ConsoleStatus>(&status, None)
            .unwrap();

        let (done, stop) = std::sync::mpsc::channel();
        let run = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(40);
            let mut saw_status = false;
            let mut saw_version = false;
            let mut operations = 0i16;
            let mut lock_gain = 0i16;
            let mut spin_target = 18;
            let mut spin_actual = 18;
            let mut flags = 0x40;
            let mut insert_at = None;
            let mut insert_polls = 0;
            let mut vt_target = 250;
            while Instant::now() < deadline {
                if stop.try_recv().is_ok() {
                    assert!(saw_status && saw_version);
                    assert!(
                        insert_polls > 1,
                        "The workstation must keep polling during seating"
                    );
                    assert_eq!(
                        (lock_gain, spin_target, vt_target, flags),
                        (22, 0, 30_000, 0x40)
                    );
                    return;
                }
                if let Some(sample) = command_reader.take_next_sample().unwrap() {
                    let message = sample.into_value();
                    assert_eq!((message.arg1, message.arg2, message.arg3), (0, 0, 0));
                    match message.cmd {
                        15 => {
                            if let Some(time) = insert_at {
                                if Instant::now() >= time {
                                    flags = 0x40;
                                    insert_at = None;
                                } else {
                                    insert_polls += 1;
                                }
                            }
                            operations += 1;
                            let mut next = ConsoleStatus {
                                data_type: 3,
                                state: 10,
                                operations,
                                lock_gain,
                                console_id: 3,
                                fid: 7,
                                sample: -99,
                                transients: 81,
                                spin_actual,
                                spin_target,
                                spin_limit: 30,
                                vt_actual: 253,
                                vt_target,
                                flags,
                                ..ConsoleStatus::default()
                            };
                            next.probe_id[..5].copy_from_slice(b"400MR");
                            status_writer.write(next, None).unwrap();
                            saw_status = true;
                        }
                        2 => match message.msgstr.as_str() {
                            "7,3,22,9,20,51,255,200," => {
                                lock_gain = 22;
                                spin_target = 20;
                                vt_target = 255;
                            }
                            "3,51,30000,200," => vt_target = 30_000,
                            "2,9,0," => {
                                spin_actual = 0;
                                spin_target = 0;
                            }
                            "1,6," => flags = 0,
                            "1,5," => insert_at = Some(Instant::now() + Duration::from_secs(10)),
                            "1,82," => flags = 0x40,
                            payload => panic!("Unexpected XPARSER payload {payload}"),
                        },
                        33 => {
                            assert!(saw_status);
                            reply_writer
                                .write(
                                    MonitorCommand {
                                        cmd: 33,
                                        arg1: 1,
                                        msgstr: "NDDS 4.2e simulator".into(),
                                        ..MonitorCommand::default()
                                    },
                                    None,
                                )
                                .unwrap();
                            saw_version = true;
                        }
                        command => panic!("Unexpected workstation command {command}"),
                    }
                } else {
                    thread::sleep(POLL);
                }
            }
            panic!("The workstation did not finish the DDS monitor exchange");
        });
        let report = diagnose_in_domain(domain, host, Some(ConsoleFamily::Mr)).unwrap();
        let runtime = tempfile::tempdir().unwrap();
        std::fs::write(
            runtime.path().join("conpar"),
            "vttype 1 1 2 0 1 2 1 0 1 64\n1 2\n0\ntraymax 7 1 768 0 1 2 1 1 1 64\n1 0\n0\n",
        )
        .unwrap();
        let globals = runtime.path().join("global");
        std::fs::write(
            &globals,
            "spintype 2 2 0 0 0 2 1 0 1 64\n1 \"liquids\"\n0\n",
        )
        .unwrap();
        let experiment = crate::fid::Parameters::load_bytes(
            b"temp 1 1 50 0 0.1 2 1 0 1 64\n1 25\n0\nvtc 1 1 50 0 0.1 2 1 0 1 64\n1 20\n0\nspin 1 1 35 0 1 2 1 0 1 64\n1 18\n0\n"
        ).unwrap();
        use crate::{inova::control::Request, magic::Value};
        let location = hardware_in_domain(
            domain,
            host,
            ConsoleFamily::Mr,
            HardwareSite {
                runtime: runtime.path(),
                globals: Some(&globals),
                spinner_limit: 30,
            },
            Request::parse("readhw", &[Value::Text("loc".into())], 2).unwrap(),
            None,
        )
        .unwrap();
        assert_eq!(location.values, [Value::Real(-99.0), Value::Real(0.0)]);
        let change = |updates| {
            hardware_in_domain(
                domain,
                host,
                ConsoleFamily::Mr,
                HardwareSite {
                    runtime: runtime.path(),
                    globals: Some(&globals),
                    spinner_limit: 30,
                },
                Request::Set {
                    updates,
                    confirm: true,
                },
                Some(&experiment),
            )
        };
        let error = change(vec![("spin".into(), Value::Real(31.0))])
            .err()
            .unwrap();
        assert!(
            error
                .to_string()
                .contains("exceeds the configured spinner limit")
        );
        let result = change(vec![
            ("lockgain".into(), Value::Real(22.0)),
            ("spin".into(), Value::Real(20.0)),
            ("temp".into(), Value::Real(25.55)),
        ])
        .unwrap();
        assert_eq!(result.snapshot.spin_hz, 18);
        assert_eq!(result.snapshot.spin_target, 20);
        assert_eq!(result.snapshot.temp_target, 255);
        assert_eq!(result.lock_calibration, [("lockgain", 22.0)]);
        let off = change(vec![("vt".into(), Value::Text("off".into()))]).unwrap();
        assert_eq!(off.snapshot.temp_target, 30_000);
        let air = |state: &str| ("eject".into(), Value::Text(state.into()));
        let spinning = change(vec![air("on")]).err().unwrap();
        assert!(spinning.to_string().contains("Stop sample spinning"));
        let mixed = change(vec![("spin".into(), Value::Real(0.0)), air("on")])
            .err()
            .unwrap();
        assert!(mixed.to_string().contains("separate commands"));
        change(vec![("spin".into(), Value::Real(0.0))]).unwrap();
        let ejected = change(vec![air("on")]).unwrap();
        assert!(ejected.snapshot.eject_air());
        let insert_started = Instant::now();
        let inserted = change(vec![air("off")]).unwrap();
        assert!(insert_started.elapsed() >= Duration::from_secs(10));
        assert!(!inserted.snapshot.eject_air());
        change(vec![air("on")]).unwrap();
        let airflow_off = change(vec![air("xoff")]).unwrap();
        assert!(!airflow_off.snapshot.eject_air());
        std::fs::write(&globals, "spintype 2 2 0 0 0 2 1 0 1 64\n1 \"mas\"\n0\n").unwrap();
        let mas = change(vec![air("on")]).err().unwrap();
        assert!(mas.to_string().contains("liquids spinner"));
        done.send(()).unwrap();
        run.join().unwrap();
        assert!(result.message.contains("confirmed 3 hardware change(s)"));
        assert!(report.contains("400-MR"));
        assert!(report.contains("completed transients 81"));
        assert!(report.contains("Probe 400MR"));
        assert!(report.contains("NDDS 4.2e simulator"), "{report}");
    }
}
