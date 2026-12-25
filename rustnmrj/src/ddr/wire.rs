// SPDX-License-Identifier: Apache-2.0
// Portions adapted from OpenVnmrJ, Copyright (C) 2015 University of Oregon.
// Modified for RustNMRJ. See rustnmrj/NOTICE.md.

// Classic CDR field order from nvacq/Monitor_Cmd.idl and Console_Stat.idl.
use serde::{Deserialize, Serialize};

pub(super) const HOST_COMMAND: &str = "h/master/cmdstrm";
pub(super) const CONSOLE_COMMAND: &str = "master/h/cmdstrm";
pub(super) const CONSOLE_STATUS: &str = "master/h/constat";
pub(super) const GETSTATBLOCK: i32 = 15;
pub(super) const NDDS_VER_QUERY: i32 = 33;
pub(super) const XPARSER: i32 = 2;

#[derive(Debug, Default, Deserialize, Serialize)]
pub(super) struct MonitorCommand {
    pub cmd: i32,
    pub arg1: i32,
    pub arg2: i32,
    pub arg3: i32,
    pub arg4: i32,
    pub arg5: i32,
    pub crc32chksum: u32,
    pub msgstr: String,
}

impl MonitorCommand {
    pub fn new(cmd: i32) -> Self {
        Self {
            cmd,
            ..Self::default()
        }
    }
}

#[derive(Debug, Default, Deserialize, Serialize)]
pub(crate) struct ConsoleStatus {
    pub data_type: i32,
    pub transients: i32,
    pub fid: i32,
    pub sample: i32,
    pub lock_frequency_ap: i32,
    pub lock_frequencies: [i32; 2],
    pub np_error: i32,
    pub spin_target: i32,
    pub spin_actual: i32,
    pub spin_limit: i32,
    pub pneumatics: [i32; 3],
    pub clock_error: i32,
    pub configured_channels: [i32; 2],
    pub active_channels: [i32; 2],
    pub receiver_np_error: i16,
    pub state: i16,
    pub operations: i16,
    pub flags: i16,
    pub lock_level: i16,
    pub receiver_gain: i16,
    pub spin_controller: [i16; 5],
    pub vt_target: i16,
    pub vt_actual: i16,
    pub vt_cutoff: i16,
    pub pneumatics_short: [i16; 2],
    pub lock_gain: i16,
    pub lock_power: i16,
    pub lock_phase: i16,
    // Two fixed arrays serialize to the same 48 contiguous CDR shorts.
    pub shims_low: [i16; 32],
    pub shims_high: [i16; 16],
    pub shim_set: i16,
    pub completion_flags: i16,
    pub rf_monitor_error: i16,
    pub rf_monitor: [i16; 8],
    pub status_rate: i16,
    pub gradient_tuning: [i16; 9],
    pub gradient_error: i16,
    pub probe_id: [u8; 20],
    pub gradient_coil_id: [u8; 12],
    pub console_id: i16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ConsoleId {
    Vnmrs = 0,
    Mr = 1,
    Dd2 = 2,
    MrDd2 = 3,
}

impl ConsoleId {
    pub(super) fn read(raw: i16) -> Option<Self> {
        match raw {
            0 => Some(Self::Vnmrs),
            1 => Some(Self::Mr),
            2 => Some(Self::Dd2),
            3 => Some(Self::MrDd2),
            _ => None,
        }
    }

    pub(super) fn family(self) -> crate::instrument::ConsoleFamily {
        use crate::instrument::ConsoleFamily;
        match self {
            Self::Mr | Self::MrDd2 => ConsoleFamily::Mr,
            Self::Vnmrs | Self::Dd2 => ConsoleFamily::Ddr,
        }
    }

    pub(super) fn uses_icat(self) -> bool {
        matches!(self, Self::Dd2 | Self::MrDd2)
    }
}

impl ConsoleStatus {
    pub fn family(&self) -> Option<crate::instrument::ConsoleFamily> {
        ConsoleId::read(self.console_id).map(ConsoleId::family)
    }

    pub fn probe(&self) -> String {
        let length = self
            .probe_id
            .iter()
            .position(|&byte| byte == 0)
            .unwrap_or(self.probe_id.len());
        String::from_utf8_lossy(&self.probe_id[..length])
            .trim()
            .to_owned()
    }
}

#[derive(Debug, Default, Deserialize, Serialize)]
pub(super) struct CodeDownload {
    pub key: i32,
    pub command: i16,
    pub status: i16,
    pub total_bytes: u32,
    pub offset: u32,
    pub sequence: u32,
    pub ack_interval: u32,
    pub crc: u32,
    pub node_id: String,
    pub label: String,
    pub message: String,
    pub data: Vec<u8>,
}

#[derive(Debug, Default, Deserialize, Serialize)]
pub(super) struct DataUpload {
    pub key: i32,
    pub kind: i32,
    pub sequence: i32,
    pub element: u32,
    pub total_bytes: u32,
    pub offset: u32,
    pub crc: u32,
    pub deserializer_flag: i32,
    pub private_data: u32,
    pub data: Vec<u8>,
}

impl rustdds::Keyed for CodeDownload {
    type K = i32;
    fn key(&self) -> Self::K {
        self.key
    }
}

impl rustdds::Keyed for DataUpload {
    type K = i32;
    fn key(&self) -> Self::K {
        self.key
    }
}

// addbfcrc starts with all bits set and returns the reflected register
// directly, before the standard CRC-32 final XOR.
pub(super) fn crc32(bytes: &[u8]) -> u32 {
    let mut register = u32::MAX;
    for &value in bytes {
        register ^= u32::from(value);
        for _ in 0..8 {
            register = (register >> 1) ^ (0xedb8_8320 * (register & 1));
        }
    }
    register
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustdds::serialization::{
        RepresentationIdentifier, deserialize_from_cdr_with_rep_id, to_writer_with_rep_id,
    };

    #[test]
    fn xp_parser_fields_match_rti_classic_cdr() {
        let command = MonitorCommand {
            msgstr: "2,3,22,".into(),
            ..MonitorCommand::new(2)
        };
        let mut actual = Vec::new();
        to_writer_with_rep_id(&mut actual, &command, RepresentationIdentifier::CDR_BE).unwrap();
        let mut expected = [2_i32, 0, 0, 0, 0, 0, 0, 8]
            .into_iter()
            .flat_map(i32::to_be_bytes)
            .collect::<Vec<_>>();
        expected.extend(b"2,3,22,\x00");
        assert_eq!(actual, expected);
    }

    #[test]
    fn console_status_decodes_the_firmware_layout_and_signed_values() {
        let mut frame = [0_u8; 288];
        for (offset, value) in [(0, 3_i32), (4, 64), (8, 12), (32, 3500), (36, 3499)] {
            frame[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
        }
        for (offset, value) in [
            (78, 20_i16),
            (80, -2),
            (100, -252),
            (108, 15),
            (110, 31),
            (112, 92),
            (114, 201),
            (176, -36),
            (178, 52),
            (208, -800),
            (210, 9),
            (286, 3),
        ] {
            frame[offset..offset + 2].copy_from_slice(&value.to_be_bytes());
        }
        frame[254..259].copy_from_slice(b"400MR");
        let (status, bytes): (ConsoleStatus, usize) =
            deserialize_from_cdr_with_rep_id(&frame, RepresentationIdentifier::CDR_BE).unwrap();
        assert_eq!(bytes, frame.len());
        assert_eq!(
            (status.data_type, status.transients, status.fid),
            (3, 64, 12)
        );
        assert_eq!((status.spin_target, status.spin_actual), (3500, 3499));
        assert_eq!(
            (status.state, status.operations, status.vt_actual),
            (20, -2, -252)
        );
        assert_eq!(
            (status.lock_gain, status.lock_power, status.lock_phase),
            (15, 31, 92)
        );
        assert_eq!((status.shims_low[0], status.shims_low[31]), (201, -36));
        assert_eq!((status.shims_high[0], status.shims_high[15]), (52, -800));
        assert_eq!(
            (status.shim_set, status.console_id, status.probe().as_str()),
            (9, 3, "400MR")
        );
    }
}
