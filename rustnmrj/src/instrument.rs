use anyhow::{Context, Result, bail, ensure};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::{
    fmt::Write as _,
    fs::{self, File, OpenOptions},
    io::{BufReader, Read as _, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConsoleFamily {
    #[default]
    Offline,
    Inova,
    Mercury,
    Mr,
    Ddr,
}

impl ConsoleFamily {
    pub const ALL: [Self; 5] = [
        Self::Offline,
        Self::Mr,
        Self::Ddr,
        Self::Inova,
        Self::Mercury,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Offline => "Offline viewer",
            Self::Inova => "INOVA",
            Self::Mercury => "Mercury-VX / Mercuryplus",
            Self::Mr => "400-MR / 400-MR DD2",
            Self::Ddr => "DDR / VNMRS / DD2",
        }
    }

    pub(crate) fn uses_tcp_broker(self) -> bool {
        matches!(self, Self::Inova | Self::Mercury)
    }

    pub(crate) fn is_dds(self) -> bool {
        matches!(self, Self::Mr | Self::Ddr)
    }

    fn installed(name: &str) -> Option<Self> {
        let name = name.trim().to_ascii_lowercase();
        match name.as_str() {
            "inova" => Some(Self::Inova),
            "mr" | "400mr" | "mr400" | "400mrdd2" | "mr400dd2" | "400-mr" | "400-mr dd2"
            | "400-mr_dd2" => Some(Self::Mr),
            "ddr" | "vnmrs" | "vnmr s" | "vnmrs dd2" | "vnmrsdd2" | "dd2" | "propulse" => {
                Some(Self::Ddr)
            }
            "mercvx" | "merc-vx" | "mercuryvx" | "mercury-vx" | "mercury vx" | "mercplus"
            | "mercuryplus" | "mercury-plus" | "mercury plus" => Some(Self::Mercury),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub console: ConsoleFamily,
    pub runtime: PathBuf,
    pub interface: String,
    pub host_ip: String,
    pub inova_address: String,
    pub inova_globals: PathBuf,
    pub inova_mas_port: PathBuf,
    pub inova_spinner_limit_hz: u16,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            console: ConsoleFamily::Offline,
            runtime: PathBuf::from("/vnmr"),
            interface: String::new(),
            host_ip: String::new(),
            inova_address: String::new(),
            inova_globals: PathBuf::new(),
            inova_mas_port: PathBuf::new(),
            inova_spinner_limit_hz: 0,
        }
    }
}

impl Profile {
    pub fn path() -> Result<PathBuf> {
        Ok(project_dirs()?.config_dir().join("instrument.json"))
    }

    pub fn load() -> Result<Self> {
        let path = Self::path()?;
        match File::open(&path) {
            Ok(file) => serde_json::from_reader(BufReader::new(file))
                .with_context(|| format!("Reading {}", path.display())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error).with_context(|| format!("Opening {}", path.display())),
        }
    }

    pub fn save(&self) -> Result<PathBuf> {
        self.validate()?;
        let path = Self::path()?;
        let parent = path.parent().unwrap();
        fs::create_dir_all(parent)?;
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        serde_json::to_writer_pretty(&mut file, self)?;
        writeln!(file)?;
        file.as_file().sync_all()?;
        file.persist(&path)?;
        Ok(path)
    }

    pub fn detect(&self) -> Result<Self> {
        let installed = self.detected_install_label()?;
        let params = read_setup_parameters(&self.runtime.join("conpar")).ok();
        let console = console_with_site(
            installed_console(&self.runtime, &installed)?,
            params.as_ref(),
        );
        let interface = read_setting(self, "CONSOLE_NIC").unwrap_or_default();
        let host_ip = read_setting(self, "CONSOLE_IP")
            .map(|subnet| format!("{subnet}.1"))
            .unwrap_or_default();
        let detected = Self {
            console,
            interface,
            host_ip,
            runtime: self.runtime.clone(),
            inova_address: self.inova_address.clone(),
            inova_globals: self.inova_globals.clone(),
            inova_mas_port: self.inova_mas_port.clone(),
            inova_spinner_limit_hz: self.inova_spinner_limit_hz,
        };
        detected.validate()?;
        Ok(detected)
    }

    fn detected_install_label(&self) -> Result<String> {
        match read_setting(self, "CONSOLE") {
            Ok(name) => return Ok(name),
            Err(error)
                if error
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|error| error.kind() == std::io::ErrorKind::NotFound) => {}
            Err(error) => return Err(error),
        }
        if let Some(name) = installed_revision_name(&self.runtime)? {
            return Ok(name);
        }
        let parameters = read_setup_parameters(&self.runtime.join("conpar"))?;
        parameters
            .text("Console")
            .map(str::to_owned)
            .context("Missing installed VNMR console type")
    }

    pub fn tcp_console_target(&self) -> Result<std::net::Ipv4Addr> {
        ensure!(
            self.console.uses_tcp_broker(),
            "Choose and save an INOVA or Mercury-VX / Mercuryplus profile first"
        );
        if !self.inova_address.is_empty() {
            return self
                .inova_address
                .parse()
                .context("Use a valid console IPv4 address");
        }
        check_host(self)?;
        let subnet = read_setting(self, "CONSOLE_IP")?;
        Ok(format!("{subnet}.2").parse()?)
    }

    pub(crate) fn dds_interface(&self) -> Result<std::net::Ipv4Addr> {
        ensure!(
            self.console.is_dds(),
            "Select a 400-MR or DDR console profile"
        );
        if self.host_ip.is_empty() {
            let subnet = read_setting(self, "CONSOLE_IP")
                .context("Set the local IPv4 address of the spectrometer Ethernet interface")?;
            Ok(format!("{subnet}.1").parse()?)
        } else {
            self.host_ip
                .parse()
                .context("Enter the host interface IPv4 address")
        }
    }

    pub(crate) fn vnmr_globals_file(&self) -> Result<PathBuf> {
        if !self.inova_globals.as_os_str().is_empty() {
            return Ok(self.inova_globals.clone());
        }
        directories::UserDirs::new()
            .map(|user| user.home_dir().join("vnmrsys/global"))
            .context("Set the path to the site's VNMR global parameter file")
    }

    pub fn validate(&self) -> Result<()> {
        if !self.inova_address.is_empty() {
            self.inova_address
                .parse::<std::net::Ipv4Addr>()
                .context("Use a valid console IPv4 address")?;
        }
        ensure!(
            self.inova_globals.as_os_str().is_empty() || self.inova_globals.is_absolute(),
            "Use an absolute path to the VNMR global parameters"
        );
        ensure!(
            self.inova_mas_port.as_os_str().is_empty() || self.inova_mas_port.is_absolute(),
            "Use an absolute device path for the CM MAS serial controller"
        );
        ensure!(
            self.runtime.is_absolute(),
            "Use an absolute path for the VNMR installation"
        );
        ensure!(
            self.interface.is_empty()
                || (self.interface.len() < 16
                    && self
                        .interface
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))),
            "Enter the Ethernet interface name, such as enp3s0"
        );
        ensure!(
            self.host_ip.is_empty()
                || matches!(self.host_ip.as_str(), "172.16.0.1" | "10.0.0.1")
                || (self.console.is_dds()
                    && self
                        .host_ip
                        .parse::<std::net::Ipv4Addr>()
                        .is_ok_and(|ip| !ip.is_unspecified()
                            && !ip.is_multicast()
                            && !ip.is_broadcast())),
            "Enter the workstation IPv4 address on the spectrometer network"
        );
        Ok(())
    }
}

fn project_dirs() -> Result<ProjectDirs> {
    ProjectDirs::from("org", "OpenVnmrJ", "RustNMRJ")
        .context("The current OS account has no writable user configuration directory")
}

#[derive(Debug, PartialEq, Eq)]
struct Endpoint {
    pid: u32,
    host: String,
    port: u16,
}

impl Endpoint {
    fn parse(bytes: &[u8]) -> Result<Self> {
        let contents = std::str::from_utf8(bytes)?.trim_end_matches('\0');
        let mut tokens = contents.split_whitespace();
        let pid = tokens
            .next()
            .context("Missing Expproc PID")?
            .parse::<u32>()?;
        let host = tokens.next().context("Missing endpoint host")?.to_owned();
        let port = tokens
            .nth(2)
            .context("Missing endpoint port")?
            .parse::<u16>()?;
        ensure!(pid > 1 && port != 0, "Invalid Expproc endpoint");
        Ok(Self { pid, host, port })
    }

    fn read(runtime: &Path) -> Result<Self> {
        let path = runtime.join("acqqueue/acqinfo2");
        let endpoint =
            Self::parse(&fs::read(&path).with_context(|| format!("Reading {}", path.display()))?)?;
        let process = fs::read_to_string(format!("/proc/{}/stat", endpoint.pid))
            .context("The PID in acqinfo2 is no longer running")?;
        let (_, stat) = process
            .rsplit_once(')')
            .context("Could not read Expproc process state")?;
        ensure!(
            process
                .rsplit_once(')')
                .is_some_and(|(name, _)| name.ends_with(" (Expproc"))
                && !stat.trim_start().starts_with('Z'),
            "The acquisition endpoint is stale"
        );
        Ok(endpoint)
    }
}

pub struct Report {
    pub summary: String,
    pub details: String,
    pub ready: bool,
}

pub fn report(profile: &Profile) -> Report {
    let mut details = format!(
        "Profile: {}\nVNMR installation: {}\n",
        profile.console.label(),
        profile.runtime.display()
    );
    if profile.console == ConsoleFamily::Offline {
        details.push_str("Select a console family to inspect a spectrometer installation.");
        return Report {
            summary: "Offline viewer".into(),
            details,
            ready: false,
        };
    }
    if profile.console.uses_tcp_broker() && !profile.inova_address.is_empty() {
        details.push_str(&format!(
            "{} TCP console address {}\nTest the heartbeat to check console communication.",
            profile.console.label(),
            profile.inova_address
        ));
        return Report {
            summary: format!("{} profile configured", profile.console.label()),
            details,
            ready: false,
        };
    }
    if profile.console.is_dds() && !cfg!(feature = "reference-runtime") {
        return match profile.dds_interface() {
            Ok(address) => {
                details.push_str(&format!("DDS domain 0 on the workstation interface {address}. Use Read DDS console status to check the firmware."));
                Report {
                    summary: format!("{} profile configured", profile.console.label()),
                    details,
                    ready: false,
                }
            }
            Err(error) => {
                details.push_str(&format!("{error:#}"));
                Report {
                    summary: "Console interface required".into(),
                    details,
                    ready: false,
                }
            }
        };
    }
    if !cfg!(target_os = "linux") {
        details.push_str(
            "Set the console IPv4 address to connect directly to INOVA from this workstation.",
        );
        return Report {
            summary: if profile.console == ConsoleFamily::Inova {
                "Console address required".into()
            } else {
                "Ubuntu host required".into()
            },
            details,
            ready: false,
        };
    }
    match check_host(profile).and_then(|()| Endpoint::read(&profile.runtime)) {
        Ok(endpoint) => {
            let nic = read_setting(profile, "CONSOLE_NIC").unwrap_or_default();
            let subnet = read_setting(profile, "CONSOLE_IP").unwrap_or_default();
            details.push_str(&format!(
                "Console interface: {nic} ({subnet}.1/24)\nExpproc PID: {}\nHost IPC: {}:{}\nConsole link and acquisition state require confirmation from the instrument.",
                endpoint.pid, endpoint.host, endpoint.port
            ));
            Report {
                summary: "Host IPC ready".into(),
                details,
                ready: true,
            }
        }
        Err(error) => {
            details.push_str(&format!(
                "{error:#}\nSee /var/log/openvnmrj and the vnmr.service journal on the Ubuntu host."
            ));
            Report {
                summary: "Host IPC unavailable".into(),
                details,
                ready: false,
            }
        }
    }
}

pub(crate) fn check_setup(profile: &Profile) -> Report {
    let mut result = Report {
        summary: "Workstation setup".into(),
        details: format!(
            "Selected profile {}\nVNMR installation {}",
            profile.console.label(),
            profile.runtime.display()
        ),
        ready: false,
    };
    inspect_local_setup(profile, &mut result.details);
    match native_acquisition_directory()
        .and_then(|directory| save_setup_log(&directory.join("logs"), &result))
    {
        Ok(path) => {
            let _ = write!(result.details, "\nSetup log {}", path.display());
        }
        Err(error) => {
            let _ = write!(result.details, "\nSetup log could not be saved: {error:#}");
        }
    }
    result
}

fn inspect_local_setup(profile: &Profile, details: &mut String) {
    let _ = writeln!(
        details,
        "\n\nLocal setup on {} {}",
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    let _ = writeln!(
        details,
        "{}",
        profile.validate().map_or_else(
            |error| format!("Profile validation failed: {error:#}"),
            |()| "Profile fields passed validation".into(),
        )
    );
    let conpar = profile.runtime.join("conpar");
    let parameters = read_setup_parameters(&conpar);
    inspect_console_evidence(profile, parameters.as_ref().ok(), details);
    match parameters {
        Ok(params) => {
            let _ = write!(details, "Read site parameters at {}", conpar.display());
            if let Some(console) = params.text("consoletype") {
                let _ = write!(details, " ({console})");
            }
            if let Some(channels) = params.number("numrfch") {
                let _ = write!(details, ", {channels} RF channels");
            }
            if let Some(receivers) = params.number("numrcvrs") {
                let _ = write!(details, ", {receivers} receivers");
            }
            details.push('\n');
        }
        Err(error) => {
            let _ = writeln!(details, "Site parameters {}: {error:#}", conpar.display());
        }
    }
    if profile.console != ConsoleFamily::Offline {
        match profile.vnmr_globals_file() {
            Ok(path) => match read_setup_parameters(&path) {
                Ok(_) => {
                    let _ = writeln!(details, "Read VNMR global parameters at {}", path.display());
                }
                Err(error) => {
                    let _ = writeln!(details, "VNMR globals {}: {error:#}", path.display());
                }
            },
            Err(error) => {
                let _ = writeln!(details, "VNMR globals: {error:#}");
            }
        }
    }
    if profile.console.is_dds() {
        match profile.dds_interface() {
            Ok(address) => match std::net::UdpSocket::bind((address, 0)) {
                Ok(_) => {
                    let _ = writeln!(
                        details,
                        "DDS interface address {address} is available for a local socket"
                    );
                }
                Err(error) => {
                    let _ = writeln!(
                        details,
                        "DDS interface address {address} cannot bind locally: {error}"
                    );
                }
            },
            Err(error) => {
                let _ = writeln!(details, "DDS interface: {error:#}");
            }
        }
    }
    if cfg!(target_os = "linux") {
        for name in [
            "bin/setacq-host",
            "bin/setacq",
            "adm/log/CONSOLE_NIC",
            "adm/log/CONSOLE_IP",
        ] {
            let path = profile.runtime.join(name);
            let _ = writeln!(
                details,
                "{}: {}",
                path.display(),
                fs::metadata(&path).map_or_else(
                    |error| error.to_string(),
                    |metadata| {
                        if metadata.is_file() {
                            "present".into()
                        } else {
                            "expected a regular file".into()
                        }
                    }
                )
            );
        }
    }
}

fn console_with_site(
    console: ConsoleFamily,
    parameters: Option<&crate::fid::Parameters>,
) -> ConsoleFamily {
    if console == ConsoleFamily::Ddr
        && parameters
            .and_then(|params| params.text("consoletype"))
            .is_some_and(|kind| matches!(kind, "400-MR" | "400-MR DD2" | "400-MR_DD2"))
    {
        ConsoleFamily::Mr
    } else {
        console
    }
}

fn inspect_console_evidence(
    profile: &Profile,
    parameters: Option<&crate::fid::Parameters>,
    details: &mut String,
) {
    let mut families = Vec::new();
    for (origin, label) in [
        (
            "adm/log/CONSOLE",
            read_setting(profile, "CONSOLE").map(Some),
        ),
        ("vnmrrev line 3", installed_revision_name(&profile.runtime)),
        (
            "conpar Console",
            Ok(parameters
                .and_then(|params| params.text("Console"))
                .map(str::to_owned)),
        ),
    ] {
        match label {
            Ok(Some(label)) => match installed_console(&profile.runtime, &label) {
                Ok(console) => {
                    let family = console_with_site(console, parameters);
                    let _ = writeln!(details, "{origin} = {label} ({})", family.label());
                    families.push((origin, family));
                }
                Err(error) => {
                    let _ = writeln!(details, "{origin} = {label}: {error:#}");
                }
            },
            Ok(None) => {
                let _ = writeln!(details, "{origin}: no console type recorded");
            }
            Err(error) => {
                let _ = writeln!(details, "{origin}: {error:#}");
            }
        }
    }
    if let Some(&(origin, detected)) = families.first() {
        for &(other, family) in &families[1..] {
            if family != detected {
                let _ = writeln!(
                    details,
                    "Conflicting console evidence: {origin} reports {}, {other} reports {}",
                    detected.label(),
                    family.label()
                );
            }
        }
        if profile.console != ConsoleFamily::Offline && profile.console != detected {
            let _ = writeln!(
                details,
                "The selected {} profile differs from the installed {} evidence",
                profile.console.label(),
                detected.label()
            );
        }
    } else {
        details.push_str("Installed console discovery found no usable evidence\n");
    }
}

fn read_setup_bytes(path: &Path, limit: u64) -> Result<Vec<u8>> {
    ensure!(
        fs::metadata(path)
            .with_context(|| format!("Inspecting {}", path.display()))?
            .is_file(),
        "Expected a regular file at {}",
        path.display()
    );
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    let file = options
        .open(path)
        .with_context(|| format!("Opening {}", path.display()))?;
    ensure!(
        file.metadata()?.is_file(),
        "Expected a regular file at {}",
        path.display()
    );
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .with_context(|| format!("Reading {}", path.display()))?;
    ensure!(
        bytes.len() as u64 <= limit,
        "{} exceeds the setup file limit of {limit} bytes",
        path.display()
    );
    Ok(bytes)
}

pub(crate) fn read_setup_parameters(path: &Path) -> Result<crate::fid::Parameters> {
    crate::fid::Parameters::load_bytes(&read_setup_bytes(path, 4 * 1024 * 1024)?)
        .with_context(|| format!("Reading VNMR parameters from {}", path.display()))
}

fn save_setup_log(directory: &Path, report: &Report) -> Result<PathBuf> {
    fs::create_dir_all(directory)?;
    let (mut file, path) = tempfile::Builder::new()
        .prefix("setup-")
        .suffix(".log")
        .tempfile_in(directory)?
        .keep()
        .context("Create persistent workstation setup log")?;
    writeln!(file, "{}\n{}", report.summary, report.details)?;
    file.sync_all()?;
    Ok(path)
}

fn read_setting(profile: &Profile, name: &str) -> Result<String> {
    let path = profile.runtime.join("adm/log").join(name);
    Ok(String::from_utf8(read_setup_bytes(&path, 4096)?)
        .with_context(|| format!("Reading {}", path.display()))?
        .trim()
        .to_owned())
}

fn installed_revision_name(runtime: &Path) -> Result<Option<String>> {
    let source = runtime.join("vnmrrev");
    match read_setup_bytes(&source, 4096) {
        Ok(bytes) => {
            let text = String::from_utf8(bytes)
                .with_context(|| format!("Read VNMR revision {}", source.display()))?;
            let name = text
                .lines()
                .nth(2)
                .map(str::trim)
                .filter(|name| !name.is_empty());
            Ok(Some(
                name.with_context(|| {
                    format!("Missing console type on line 3 of {}", source.display())
                })?
                .to_owned(),
            ))
        }
        Err(error)
            if error
                .downcast_ref::<std::io::Error>()
                .is_some_and(|cause| cause.kind() == std::io::ErrorKind::NotFound) =>
        {
            Ok(None)
        }
        Err(error) => {
            Err(error).with_context(|| format!("Read VNMR revision {}", source.display()))
        }
    }
}

// The legacy Mercury shares its conpar Console value with Mercury-VX.
// OpenVnmrJ's patch installer uses vnmrrev and then the Expproc binary to
// determine which installed transport the generic Mercury name describes.
fn installed_console(runtime: &Path, label: &str) -> Result<ConsoleFamily> {
    let console = ConsoleFamily::installed(label);
    let generic_mercury = matches!(
        label.trim().to_ascii_lowercase().as_str(),
        "mercury" | "merc"
    );
    if !generic_mercury && console != Some(ConsoleFamily::Mercury) {
        return console.with_context(|| format!("Unrecognized installed console {label}"));
    }

    if let Some(revision) = installed_revision_name(runtime)? {
        if ConsoleFamily::installed(&revision) == Some(ConsoleFamily::Mercury) {
            return Ok(ConsoleFamily::Mercury);
        }
        if !generic_mercury {
            bail!(
                "Conflicting Mercury generation evidence in vnmrrev ({revision}) and console label ({label})"
            );
        }
    } else if !generic_mercury
        || fs::metadata(runtime.join("acqbin/Expproc"))
            .is_ok_and(|file| file.is_file() && file.len() > 0)
    {
        return Ok(ConsoleFamily::Mercury);
    }
    bail!(
        "This Mercury installation does not identify a VX or Mercuryplus broker. Older Mercury requires the Acqproc protocol."
    );
}

fn check_host(profile: &Profile) -> Result<()> {
    ensure!(
        cfg!(target_os = "linux"),
        "Acquisition requires the Linux console workstation"
    );
    ensure!(
        profile.console != ConsoleFamily::Offline,
        "Select a console family first"
    );
    profile.validate()?;
    let installed = read_setting(profile, "CONSOLE")?;
    ensure!(
        installed_console(&profile.runtime, &installed)? == profile.console,
        "The selected console family does not match the installation ({installed})"
    );
    ensure!(
        profile.runtime.join("acqbin/acqpresent").is_file(),
        "Run the VNMR console setup on this host first"
    );
    let nic = read_setting(profile, "CONSOLE_NIC")?;
    let subnet = read_setting(profile, "CONSOLE_IP")?;
    ensure!(
        matches!(subnet.as_str(), "172.16.0" | "10.0.0"),
        "Unexpected console subnet {subnet}"
    );
    ensure!(
        profile.interface.is_empty() || profile.interface == nic,
        "The profile interface differs from setNIC ({nic})"
    );
    ensure!(
        profile.host_ip.is_empty() || profile.host_ip == format!("{subnet}.1"),
        "The profile address differs from setNIC ({subnet}.1)"
    );
    ensure!(
        !nic.is_empty() && !nic.contains('/'),
        "The installation has no valid console interface"
    );
    let output = Command::new("ip")
        .args(["-o", "-4", "addr", "show", "up", "dev", &nic])
        .output()
        .context("Running iproute2 to verify the console interface")?;
    let expected = format!("{subnet}.1/24");
    ensure!(
        output.status.success()
            && String::from_utf8_lossy(&output.stdout)
                .split_whitespace()
                .any(|word| word == expected),
        "{nic} does not have the configured address {expected} on an enabled link"
    );
    Ok(())
}

pub(crate) fn require_native_simulator(address: std::net::Ipv4Addr) -> Result<()> {
    ensure!(
        address.is_loopback(),
        "Native hardware writes are limited to the console simulator until the firmware and probe have been qualified on the instrument"
    );
    Ok(())
}

pub(crate) fn probe_tcp_console(profile: &Profile) -> Result<String> {
    log_probe(profile.console, || {
        crate::inova::diagnose(profile.tcp_console_target()?, profile.console)
    })
}

pub(crate) fn probe_dds_console(profile: &Profile) -> Result<String> {
    log_probe(profile.console, || {
        crate::ddr::diagnose(profile.dds_interface()?, Some(profile.console))
    })
}

fn log_probe(console: ConsoleFamily, probe: impl FnOnce() -> Result<String>) -> Result<String> {
    let started = std::time::Instant::now();
    let directory = native_acquisition_directory()?.join("logs");
    fs::create_dir_all(&directory)?;
    let (mut file, path) = tempfile::Builder::new()
        .prefix("probe-")
        .suffix(".log")
        .tempfile_in(directory)?
        .keep()
        .context("Create persistent console diagnostic log")?;
    writeln!(file, "{} connection probe", console.label())?;
    file.flush()?;
    let result = probe();
    match &result {
        Ok(report) => writeln!(file, "{report}")?,
        Err(error) => writeln!(file, "{error:#}")?,
    }
    writeln!(file, "Elapsed {:.2} s", started.elapsed().as_secs_f32())?;
    file.sync_all()?;
    match result {
        Ok(report) => Ok(format!("{report}\nLog {}", path.display())),
        Err(error) => {
            Err(error).with_context(|| format!("Console probe failed. Log {}", path.display()))
        }
    }
}

pub(crate) fn native_processed_directory() -> Result<PathBuf> {
    Ok(project_dirs()?.data_local_dir().join("processed"))
}

pub(crate) fn native_acquisition_directory() -> Result<PathBuf> {
    Ok(project_dirs()?.data_local_dir().join("inova-data"))
}

/// The existing setup script owns host network and service provisioning.
pub fn provision(profile: &Profile) -> Result<()> {
    ensure!(
        cfg!(target_os = "linux"),
        "Console setup requires the Linux console workstation"
    );
    ensure!(
        profile.console != ConsoleFamily::Offline,
        "Select a console family first"
    );
    let installed = read_setting(profile, "CONSOLE")?;
    ensure!(
        installed_console(&profile.runtime, &installed)? == profile.console,
        "Installed console family is {installed}"
    );
    let setup = profile.runtime.join("bin/setacq-host");
    ensure!(
        setup.is_file(),
        "Install the RustNMRJ branch's host-only acquisition setup helper before provisioning"
    );
    let status = Command::new("/usr/bin/sudo")
        .arg("--")
        .arg(setup)
        .status()
        .context("Starting interactive VNMR console setup")?;
    ensure!(status.success(), "setacq returned {status}");
    Ok(())
}

pub fn start_communications(profile: &Profile) -> Result<String> {
    check_host(profile)?;
    // Older wrappers interpret any arguments as a toggle.
    ensure!(
        profile.runtime.join("acqbin/acqlog.sh").is_file(),
        "Install the updated Linux acquisition scripts to start communications here"
    );
    let output = Command::new("/usr/bin/sudo")
        .args(["-n", "--"])
        .arg(profile.runtime.join("acqbin/startStopProcs"))
        .arg("start")
        .output()
        .context("Starting the existing acquisition service")?;
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    ensure!(
        output.status.success(),
        "Cannot start acquisition communications ({})\n{text}",
        output.status
    );
    Ok(text)
}

#[derive(Clone, Copy)]
pub enum Acquisition {
    Go,
    Abort,
}

pub struct CommandResult {
    pub output: String,
    pub log: PathBuf,
    pub experiment: PathBuf,
}

#[cfg(unix)]
fn run_as_operator() -> Result<()> {
    // id uses the effective UID, which also covers a GUI started through sudo.
    let result = Command::new("/usr/bin/id").arg("-u").output()?;
    ensure!(
        result.status.success() && result.stdout != b"0\n",
        "Use your normal workstation login to run experiments"
    );
    Ok(())
}

#[cfg(not(unix))]
fn run_as_operator() -> Result<()> {
    bail!("Acquisition requires the Linux console workstation");
}

fn copy_new(source: &Path, destination: &Path) -> Result<()> {
    let mut input = File::open(source).with_context(|| format!("Opening {}", source.display()))?;
    let mut output = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination)?;
    std::io::copy(&mut input, &mut output)?;
    Ok(())
}

fn workspace(profile: &Profile) -> Result<PathBuf> {
    let root = project_dirs()?.data_local_dir().join("vnmr");
    let workspace = root.join(match profile.console {
        ConsoleFamily::Inova => "inova",
        ConsoleFamily::Mercury => "mercury",
        ConsoleFamily::Mr => "mr",
        ConsoleFamily::Ddr => "ddr",
        ConsoleFamily::Offline => bail!("Select a console first"),
    });
    for directory in ["maclib", "persistence", "psglib", "seqlib", "shapelib"] {
        fs::create_dir_all(workspace.join(directory))?;
    }
    let global = workspace.join("global");
    if !global.exists() {
        copy_new(&profile.runtime.join("user_templates/global"), &global)?;
    }
    Ok(workspace)
}

/// Keep the command path in VNMR. The Rust app never emits console opcodes.
pub fn acquire(
    profile: &Profile,
    action: Acquisition,
    template: Option<&Path>,
) -> Result<CommandResult> {
    check_host(profile)?;
    Endpoint::read(&profile.runtime)?;
    run_as_operator()?;
    let workspace = workspace(profile)?;
    let work_lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(workspace.join("command.lock"))?;
    work_lock
        .try_lock()
        .context("Another RustNMRJ command is using this workspace")?;
    let (number, command) = match action {
        Acquisition::Go => {
            let parameters = template.context("Choose a calibrated experiment parameter file")?;
            ensure!(parameters.is_file(), "Choose a readable VNMR procpar file");
            let selected = crate::fid::Parameters::open(parameters)?;
            ensure!(
                selected
                    .text("seqfil")
                    .is_some_and(|value| !value.is_empty()),
                "The parameter file does not declare a pulse sequence"
            );
            let original = fs::read(parameters)?;
            let (number, directory) = allocate_experiment(&workspace)?;
            for name in ["curpar", "procpar"] {
                fs::write(directory.join(name), &original)?;
            }
            let mut marker = tempfile::NamedTempFile::new_in(&workspace)?;
            writeln!(marker, "{number}")?;
            marker.persist(workspace.join("last-experiment"))?;
            (number, "file='exp' go('sync')")
        }
        Acquisition::Abort => (last_experiment(&workspace)?, "file='exp' aa"),
    };
    let experiment = workspace.join(format!("exp{number}"));
    let log_directory = workspace.join("logs");
    fs::create_dir_all(&log_directory)?;
    let prefix = format!(
        "vnmr-{}-",
        SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs()
    );
    let (log_file, log) = tempfile::Builder::new()
        .prefix(&prefix)
        .suffix(".log")
        .tempfile_in(&log_directory)?
        .keep()?;
    let mut log_file = log_file;
    writeln!(log_file, "Vnmrbg {command}")?;
    let status = vnmr_command(&profile.runtime, &workspace, number, command)?
        .stdin(Stdio::null())
        .stdout(log_file.try_clone()?)
        .stderr(log_file.try_clone()?)
        .status()
        .with_context(|| format!("Running VNMR, see {}", log.display()))?;
    writeln!(log_file, "Process exit: {status}")?;
    let output = read_log_tail(&log)?;
    let psg_errors = workspace.join("psg.error");
    if matches!(action, Acquisition::Go) && psg_errors.is_file() {
        let errors = read_log_tail(&psg_errors)?;
        ensure!(
            errors.trim().is_empty(),
            "VNMR pulse-sequence report for experiment {number}\n{errors}\nLog: {}",
            log.display()
        );
    }
    ensure!(
        status.success(),
        "VNMR returned {status}. See {}\n{output}",
        log.display()
    );
    Ok(CommandResult {
        output,
        log,
        experiment,
    })
}

fn vnmr_command(runtime: &Path, workspace: &Path, number: u16, text: &str) -> Result<Command> {
    let bin = runtime.join("bin");
    let mut path = vec![bin.clone()];
    path.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));
    let mut command = Command::new(bin.join("Vnmrbg"));
    command
        .arg("-mback")
        .arg(format!("-n{number}"))
        .arg(text)
        .env("vnmrsystem", runtime)
        .env("vnmruser", workspace)
        .env("PATH", std::env::join_paths(path)?)
        .current_dir(workspace);
    Ok(command)
}

/// Verify that the native interpreter can run under the current login without a VNMR profile.
pub fn check_processing_engine(runtime: &Path) -> Result<String> {
    ensure!(
        runtime.is_absolute(),
        "Use an absolute path for the VNMR installation"
    );
    let temporary = tempfile::tempdir()?;
    let workspace = temporary.path();
    for directory in ["exp1/acqfil", "exp1/datdir", "maclib", "persistence"] {
        fs::create_dir_all(workspace.join(directory))?;
    }
    copy_new(
        &runtime.join("user_templates/global"),
        &workspace.join("global"),
    )?;
    let parameters = runtime.join("fidlib/fid1d.fid/procpar");
    copy_new(&parameters, &workspace.join("exp1/curpar"))?;
    copy_new(&parameters, &workspace.join("exp1/procpar"))?;
    let log = workspace.join("engine.log");
    let output = File::create(&log)?;
    let mut child = vnmr_command(
        runtime,
        workspace,
        1,
        "write('file',curexp+'/rustnmrj-ready','RustNMRJ processing engine ready')",
    )?
    .stdin(Stdio::null())
    .stdout(output.try_clone()?)
    .stderr(output)
    .spawn()
    .context("Launching the processing engine")?;
    let start = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() > std::time::Duration::from_secs(15) {
            let _ = child.kill();
            let _ = child.wait();
            bail!(
                "VNMR processing check timed out
{}",
                read_log_tail(&log)?
            );
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    let result = fs::read_to_string(workspace.join("exp1/rustnmrj-ready")).unwrap_or_default();
    ensure!(
        status.success() && result.trim() == "RustNMRJ processing engine ready",
        "The processing engine did not complete its test command ({status})
{}",
        read_log_tail(&log)?
    );
    Ok(result.trim().to_string())
}

fn allocate_experiment(workspace: &Path) -> Result<(u16, PathBuf)> {
    // Reserve high VNMR experiment numbers for this isolated workspace. Never reuse an
    // earlier experiment because the legacy go command clears the active acqfil.
    for number in 8000..=9999 {
        let experiment = workspace.join(format!("exp{number}"));
        match fs::create_dir(&experiment) {
            Ok(()) => {
                fs::create_dir(experiment.join("acqfil"))?;
                fs::create_dir(experiment.join("datdir"))?;
                return Ok((number, experiment));
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        }
    }
    bail!(
        "The RustNMRJ experiment-number range is full. Archive older runs before submitting another."
    )
}

fn last_experiment(workspace: &Path) -> Result<u16> {
    let number = fs::read_to_string(workspace.join("last-experiment"))
        .context("No acquisition has been submitted from this workspace")?
        .trim()
        .parse::<u16>()
        .context("Invalid saved experiment number")?;
    ensure!(
        (8000..=9999).contains(&number) && workspace.join(format!("exp{number}/curpar")).is_file(),
        "The most recently submitted experiment could not be found"
    );
    Ok(number)
}

pub fn latest_fid(profile: &Profile) -> Result<PathBuf> {
    let workspace = workspace(profile)?;
    let number = last_experiment(&workspace)?;
    let fid = workspace.join(format!("exp{number}/acqfil/fid"));
    ensure!(
        fid.is_file(),
        "Acquired data are not available yet for experiment {number}"
    );
    Ok(fid)
}

fn read_log_tail(path: &Path) -> Result<String> {
    use std::io::Read;
    let mut file = File::open(path)?;
    let offset = file.metadata()?.len().saturating_sub(64 * 1024);
    file.seek(SeekFrom::Start(offset))?;
    let mut output = Vec::new();
    file.take(64 * 1024).read_to_end(&mut output)?;
    Ok(String::from_utf8_lossy(&output).into_owned())
}

pub(crate) mod acqproc;

#[cfg(test)]
mod tests {
    #[test]
    fn mercury_detection_uses_revision_or_broker_evidence_without_connecting() {
        let temp = tempfile::tempdir().unwrap();
        let profile = Profile {
            runtime: temp.path().to_owned(),
            ..Profile::default()
        };
        let logs = temp.path().join("adm/log");
        fs::create_dir_all(&logs).unwrap();
        fs::write(logs.join("CONSOLE"), "mercury\n").unwrap();

        let error = profile.detect().unwrap_err();
        assert!(format!("{error:#}").contains("requires the Acqproc protocol"));
        let bin = temp.path().join("acqbin");
        fs::create_dir(&bin).unwrap();
        fs::write(bin.join("Expproc"), []).unwrap();
        assert!(profile.detect().is_err());
        fs::write(bin.join("Expproc"), b"fixture").unwrap();
        assert_eq!(profile.detect().unwrap().console, ConsoleFamily::Mercury);
        fs::write(temp.path().join("vnmrrev"), "VERSION\nrevision\nmercury\n").unwrap();
        assert!(profile.detect().is_err());
        fs::write(temp.path().join("vnmrrev"), "VERSION\nrevision\nmercvx\n").unwrap();
        assert_eq!(profile.detect().unwrap().console, ConsoleFamily::Mercury);
        fs::write(logs.join("CONSOLE"), "mercplus\n").unwrap();
        assert_eq!(profile.detect().unwrap().console, ConsoleFamily::Mercury);
        fs::write(temp.path().join("vnmrrev"), "VERSION\nrevision\nmercury\n").unwrap();
        assert!(format!("{:#}", profile.detect().unwrap_err()).contains("Conflicting Mercury"));
        fs::write(logs.join("CONSOLE"), "mercury\n").unwrap();
        fs::write(temp.path().join("vnmrrev"), "VERSION\nrevision\n\n").unwrap();
        assert!(format!("{:#}", profile.detect().unwrap_err()).contains("Missing console type"));
        fs::write(temp.path().join("vnmrrev"), "VERSION\nrevision\nmercvx\n").unwrap();

        fs::remove_file(logs.join("CONSOLE")).unwrap();
        assert_eq!(profile.detect().unwrap().console, ConsoleFamily::Mercury);
        fs::remove_file(temp.path().join("vnmrrev")).unwrap();
        fs::write(
            temp.path().join("conpar"),
            b"Console 2 2 32 0 0 2 1 0 1 64\n1 \"mercury\"\n0\n",
        )
        .unwrap();
        assert_eq!(profile.detect().unwrap().console, ConsoleFamily::Mercury);
    }

    use super::*;

    #[test]
    fn setup_diagnostics_report_each_local_failure_and_write_a_copy() {
        let workspace = tempfile::tempdir().unwrap();
        let profile = Profile {
            console: ConsoleFamily::Mr,
            runtime: workspace.path().to_path_buf(),
            inova_globals: workspace.path().join("missing-globals"),
            host_ip: "invalid-address".into(),
            ..Profile::default()
        };
        let mut result = report(&profile);
        inspect_local_setup(&profile, &mut result.details);
        for evidence in [
            "Profile validation failed",
            "Installed console discovery",
            "Site parameters",
            "missing-globals",
            "DDS interface",
        ] {
            assert!(result.details.contains(evidence), "{}", result.details);
        }
        let path = save_setup_log(&workspace.path().join("logs"), &result).unwrap();
        let saved = fs::read_to_string(path).unwrap();
        assert_eq!(saved, format!("{}\n{}\n", result.summary, result.details));
        assert!(!result.ready);
    }

    #[test]
    fn setup_reports_site_and_revision_conflicts_and_refuses_special_files() {
        let workspace = tempfile::tempdir().unwrap();
        let install = workspace.path();
        let logs = install.join("adm/log");
        fs::create_dir_all(&logs).unwrap();
        fs::write(logs.join("CONSOLE"), "dd2\n").unwrap();
        fs::write(install.join("vnmrrev"), "VERSION\nrevision\ninova\n").unwrap();
        let site = install.join("conpar");
        fs::write(&site, b"Console 2 2 32 0 0 2 1 0 1 64\n1 \"dd2\"\n0\nconsoletype 2 2 32 0 0 2 1 0 1 64\n1 \"400-MR DD2\"\n0\n").unwrap();
        let profile = Profile {
            console: ConsoleFamily::Ddr,
            runtime: install.to_path_buf(),
            inova_globals: install.join("missing-globals"),
            ..Profile::default()
        };
        let mut details = String::new();
        inspect_local_setup(&profile, &mut details);
        assert_eq!(profile.detect().unwrap().console, ConsoleFamily::Mr);
        for result in [
            "adm/log/CONSOLE = dd2 (400-MR / 400-MR DD2)",
            "vnmrrev line 3 = inova",
            "Conflicting console evidence",
            "differs from the installed",
        ] {
            assert!(details.contains(result), "{details}");
        }
        fs::write(logs.join("CONSOLE_NIC"), vec![b'a'; 4097]).unwrap();
        assert!(
            format!("{:#}", read_setting(&profile, "CONSOLE_NIC").unwrap_err())
                .contains("exceeds the setup file limit")
        );
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let fifo = install.join("config-fifo");
            let cpath = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
            assert_eq!(unsafe { libc::mkfifo(cpath.as_ptr(), 0o600) }, 0);
            let symlink = install.join("fifo-link");
            std::os::unix::fs::symlink(&fifo, &symlink).unwrap();
            let error = read_setup_bytes(&symlink, 4096).unwrap_err();
            assert!(format!("{error:#}").contains("Expected a regular file"));
        }
    }

    #[test]
    fn native_control_rejects_a_physical_network_address() {
        assert!(require_native_simulator(std::net::Ipv4Addr::LOCALHOST).is_ok());
        assert!(require_native_simulator(std::net::Ipv4Addr::new(172, 16, 0, 2)).is_err());
        assert!(require_native_simulator(std::net::Ipv4Addr::UNSPECIFIED).is_err());
    }

    #[test]
    fn checks_family_and_endpoint_fields() {
        assert_eq!(
            ConsoleFamily::installed("mercplus\n"),
            Some(ConsoleFamily::Mercury)
        );
        assert_eq!(ConsoleFamily::installed("dd2"), Some(ConsoleFamily::Ddr));
        assert_eq!(
            ConsoleFamily::installed("MR400DD2"),
            Some(ConsoleFamily::Mr)
        );
        assert_eq!(ConsoleFamily::installed("unknown"), None);
        let endpoint = Endpoint::parse(b"1063 local -1 -1 34105\0").unwrap();
        assert_eq!(endpoint.port, 34105);
        assert!(Endpoint::parse(b"1063 local -1 -1\0").is_err());
        assert!(Endpoint::parse(b"0 local -1 -1 0").is_err());
    }

    #[test]
    fn preserves_previous_experiments() {
        let workspace = tempfile::tempdir().unwrap();
        let (first, path) = allocate_experiment(workspace.path()).unwrap();
        fs::write(path.join("acqfil/fid"), b"previous acquisition").unwrap();
        let (next, _) = allocate_experiment(workspace.path()).unwrap();
        assert_eq!(next, first + 1);
        assert_eq!(
            fs::read(path.join("acqfil/fid")).unwrap(),
            b"previous acquisition"
        );
    }

    #[test]
    fn respects_configured_network_limits() {
        let mut profile = Profile {
            interface: "enp3s0".into(),
            host_ip: "172.16.0.1".into(),
            ..Profile::default()
        };
        assert!(profile.validate().is_ok());
        profile.interface = "../bad".into();
        assert!(profile.validate().is_err());
        profile.interface.clear();
        profile.host_ip = "192.168.4.7".into();
        assert!(profile.validate().is_err());
    }
}
