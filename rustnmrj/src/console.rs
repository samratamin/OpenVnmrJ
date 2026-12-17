use crate::{fid::Dataset, instrument::Profile};
use anyhow::{Context, Result, ensure};
use directories::ProjectDirs;
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    path::PathBuf,
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc::{self, Receiver, SyncSender},
    thread,
};

const READY: &str = "RustNMRJ VNMR command stream ready";
const OUTPUT_LIMIT: usize = 128 * 1024;

pub struct Session {
    child: Child,
    input: Option<ChildStdin>,
    output: Receiver<String>,
    pub workspace: PathBuf,
    pub transcript: String,
    pub ready: bool,
    exited: bool,
}

impl Session {
    pub fn start(profile: &Profile, archive: Option<&Dataset>) -> Result<Self> {
        profile.validate()?;
        let root = ProjectDirs::from("org", "OpenVnmrJ", "RustNMRJ")
            .context("The current account has no workspace directory")?
            .data_local_dir()
            .join("sessions");
        fs::create_dir_all(&root)?;
        let directory = tempfile::Builder::new().prefix("vnmr-").tempdir_in(&root)?;
        let workspace = directory.path();
        for name in [
            "exp1/acqfil",
            "exp1/datdir",
            "maclib",
            "persistence",
            "seqlib",
            "psglib",
            "shapelib",
        ] {
            fs::create_dir_all(workspace.join(name))?;
        }
        fs::copy(
            profile.runtime.join("user_templates/global"),
            workspace.join("global"),
        )
        .context("Opening the installed VNMR global parameter template")?;
        let parameters = archive
            .map(|archive| archive.directory.join("procpar"))
            .unwrap_or_else(|| profile.runtime.join("fidlib/fid1d.fid/procpar"));
        for name in ["curpar", "procpar"] {
            fs::copy(&parameters, workspace.join("exp1").join(name))
                .with_context(|| format!("Reading {}", parameters.display()))?;
        }
        if let Some(archive) = archive {
            let target = if archive.header.is_spectrum() {
                "exp1/datdir/data"
            } else {
                "exp1/acqfil/fid"
            };
            fs::copy(&archive.data_path, workspace.join(target))
                .context("Copying the archive into the command workspace")?;
        }
        let bin = profile.runtime.join("bin");
        let mut path = vec![bin.clone()];
        path.extend(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        ));
        let mut child = Command::new(bin.join("Vnmrbg"))
            .args(["-mback", "-n1", "--command-stream"])
            .env("vnmrsystem", &profile.runtime)
            .env("vnmruser", workspace)
            .env("PATH", std::env::join_paths(path)?)
            .current_dir(workspace)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("Launching {}", bin.join("Vnmrbg").display()))?;
        let input = child.stdin.take();
        let (sender, output) = mpsc::sync_channel(160);
        read_stream(child.stdout.take().unwrap(), sender.clone());
        read_stream(child.stderr.take().unwrap(), sender);
        Ok(Self {
            child,
            input,
            output,
            workspace: directory.keep(),
            transcript: String::new(),
            ready: false,
            exited: false,
        })
    }

    pub fn poll(&mut self) {
        for _ in 0..160 {
            let Ok(line) = self.output.try_recv() else {
                break;
            };
            if line.trim() == READY {
                self.ready = true;
            }
            self.append(&line);
        }
        if !self.exited
            && let Ok(Some(status)) = self.child.try_wait()
        {
            self.exited = true;
            self.ready = false;
            self.input = None;
            self.append(&format!("\nVNMR command session ended ({status}).\n"));
        }
    }

    pub fn send(&mut self, command: &str) -> Result<()> {
        ensure!(self.ready, "The VNMR command interpreter is not ready");
        ensure!(
            command.len() <= 4093 && !command.contains(['\n', '\r', '\0']),
            "Enter one VNMR command line of up to 4093 bytes"
        );
        let input = self
            .input
            .as_mut()
            .context("The VNMR command session is closed")?;
        writeln!(input, "{command}")?;
        input.flush()?;
        self.append(&format!("> {command}\n"));
        Ok(())
    }

    pub fn close_input(&mut self) {
        self.ready = false;
        self.input = None;
    }

    pub fn is_closed(&self) -> bool {
        self.exited
    }

    fn append(&mut self, text: &str) {
        self.transcript.push_str(text);
        if self.transcript.len() > OUTPUT_LIMIT {
            let mut index = self.transcript.len() - OUTPUT_LIMIT;
            while !self.transcript.is_char_boundary(index) {
                index += 1;
            }
            self.transcript.drain(..index);
        }
    }
}

fn read_stream(reader: impl Read + Send + 'static, sender: SyncSender<String>) {
    thread::spawn(move || {
        let mut reader = BufReader::new(reader);
        loop {
            let mut bytes = Vec::new();
            let Ok(count) = (&mut reader).take(8192).read_until(b'\n', &mut bytes) else {
                break;
            };
            if count == 0
                || sender
                    .send(String::from_utf8_lossy(&bytes).into_owned())
                    .is_err()
            {
                break;
            }
        }
    });
}
