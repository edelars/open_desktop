//! The one codec of the controller (address 0): root node 0, Audio Function Group 1, stereo output
//! converter 2 and a Line Out pin complex 3 (AUDIO_DEVICE.md section 4.3). Verb and parameter
//! encodings follow the Intel High Definition Audio Specification, Revision 1.0a, section 7.3.
//! The codec answers every valid verb addressed to it; a verb it does not implement for the node
//! is answered with 0 (section 7.3.1) and counted.

/// Node IDs of the topology.
pub(super) const NID_ROOT: u8 = 0;
pub(super) const NID_AFG: u8 = 1;
pub(super) const NID_DAC: u8 = 2;
pub(super) const NID_PIN: u8 = 3;

/// Parameter 00h of the root: codec Vendor ID (project vendor `0xD1A6`) and Device ID.
pub const HDA_CODEC_VENDOR_DEVICE_ID: u32 = 0xD1A6_0001;
/// Parameter 02h: specification 1.0 (MajRev 1, MinRev 0), revision 1, stepping 0.
const REVISION_ID: u32 = 0x0010_0100;
/// Parameter 04h: the root has one function group starting at NID 1, the AFG two widgets at 2.
const ROOT_SUBORDINATES: u32 = ((NID_AFG as u32) << 16) | 1;
const AFG_SUBORDINATES: u32 = ((NID_DAC as u32) << 16) | 2;
/// Parameter 05h: Audio Function Group, no unsolicited responses.
const FUNCTION_GROUP_AUDIO: u32 = 0x01;
/// Parameter 08h: no beep generator; delays are 0 on every widget of the path, so 0 here too.
const AFG_CAPABILITIES: u32 = 0;
/// Parameter 09h of the converter: type 0 (Audio Output), Format Override (bit 4), stereo (bit 0).
const DAC_WIDGET_CAPS: u32 = 0x0000_0011;
/// Parameter 09h of the pin: type 4 (Pin Complex), Conn List (bit 8), stereo (bit 0).
const PIN_WIDGET_CAPS: u32 = 0x0040_0101;
/// Parameter 0Ah: 16-bit samples (B16, bit 17) at 48 kHz (R7, bit 6).
const PCM_SIZE_RATES: u32 = (1 << 17) | (1 << 6);
/// Parameter 0Bh: PCM.
const STREAM_FORMATS: u32 = 1;
/// Parameter 0Ch: output capable (bit 4); no input, headphone drive, presence detect or EAPD.
const PIN_CAPS: u32 = 1 << 4;
/// Parameter 0Eh of the pin: one short-form entry (the converter).
const PIN_CONNECTION_LIST_LENGTH: u32 = 1;
/// Parameter 0Fh of the AFG: D0 and D3.
const AFG_POWER_STATES: u32 = (1 << 3) | (1 << 0);
/// Implementation ID (verb F20h) at power-on: board vendor `0xD1A6`, SKU 1.
pub(super) const SUBSYSTEM_ID: u32 = 0xD1A6_0001;
/// Configuration Default of the pin (verb F1Ch) at power-on: jack (connectivity 00b), external
/// rear (location 01h), Line Out (0h), 1/8" stereo (1h), green (4h), no jack detect (misc bit 0),
/// association 1, sequence 0.
pub(super) const PIN_CONFIG_DEFAULT: u32 = 0x0101_4110;
/// Pin Widget Control bits the pin keeps: Out Enable (bit 6) only.
pub(super) const PIN_CONTROL_OUT_ENABLE: u8 = 1 << 6;
/// Power states D0 and D3 (PS-Set encoding).
const POWER_D0: u8 = 0;
const POWER_D3: u8 = 3;
const POWER_ERROR: u32 = 1 << 8;

/// Codec controls. `reset` (the controller reset and the AFG Function Reset) returns them to
/// power-on values except the Implementation ID and the Configuration Default, which the
/// specification keeps across resets (sections 7.3.3.30 and 7.3.3.31).
#[derive(Clone, Debug)]
pub(super) struct Codec {
    afg_power: u8,
    afg_power_error: bool,
    subsystem_id: u32,
    pin_config_default: u32,
    converter_format: u16,
    /// Stream (7:4) and lowest channel (3:0).
    converter_stream_channel: u8,
    /// 0-indexed: 1 is two channels.
    converter_channel_count: u8,
    pin_control: u8,
}

/// What a verb did, besides its response.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum VerbEffect {
    /// The verb is implemented for the node.
    Handled,
    /// The node has no such verb (or no such node): answered with 0.
    Unsupported,
}

impl Codec {
    pub(super) fn new() -> Self {
        Self {
            afg_power: POWER_D0,
            afg_power_error: false,
            subsystem_id: SUBSYSTEM_ID,
            pin_config_default: PIN_CONFIG_DEFAULT,
            converter_format: 0,
            converter_stream_channel: 0,
            converter_channel_count: 1,
            pin_control: 0,
        }
    }

    pub(super) fn reset(&mut self) {
        *self = Self {
            subsystem_id: self.subsystem_id,
            pin_config_default: self.pin_config_default,
            ..Self::new()
        };
    }

    /// Stream number the converter decodes (`SET_CHANNEL_STREAMID` bits 7:4).
    pub(super) fn converter_stream(&self) -> u8 {
        self.converter_stream_channel >> 4
    }

    pub(super) fn pin_output_enabled(&self) -> bool {
        self.pin_control & PIN_CONTROL_OUT_ENABLE != 0
    }

    /// Executes one 32-bit command (section 7.3, figure 58). `None` when no response is due: the
    /// null command (bits 27:0 all zero) or a codec address other than 0 (no codec there).
    pub(super) fn execute(&mut self, command: u32) -> Option<(u32, VerbEffect)> {
        if command & 0x0FFF_FFFF == 0 || command >> 28 != 0 {
            return None;
        }
        let nid = ((command >> 20) & 0xFF) as u8;
        let verb = command & 0xF_FFFF;
        Some(self.verb(nid, verb))
    }

    fn verb(&mut self, nid: u8, verb: u32) -> (u32, VerbEffect) {
        use VerbEffect::{Handled, Unsupported};
        let id4 = verb >> 16;
        // 4-bit verbs (16-bit payload) are those whose identifier is not 7h or Fh.
        if id4 != 0x7 && id4 != 0xF {
            let payload = (verb & 0xFFFF) as u16;
            return match (id4, nid) {
                (0xA, NID_DAC) => (u32::from(self.converter_format), Handled),
                (0x2, NID_DAC) => {
                    self.converter_format = payload;
                    (0, Handled)
                }
                _ => (0, Unsupported),
            };
        }
        let id = verb >> 8;
        let payload = (verb & 0xFF) as u8;
        match (id, nid) {
            (0xF00, _) => match Self::parameter(nid, payload) {
                Some(value) => (value, Handled),
                None => (0, Unsupported),
            },
            (0xF02, NID_PIN) => (if payload == 0 { u32::from(NID_DAC) } else { 0 }, Handled),
            (0xF05, NID_AFG) => {
                let error = if self.afg_power_error { POWER_ERROR } else { 0 };
                let state = u32::from(self.afg_power);
                (error | (state << 4) | state, Handled)
            }
            (0x705, NID_AFG) => {
                let requested = payload & 0xF;
                self.afg_power_error = !matches!(requested, POWER_D0 | POWER_D3);
                if !self.afg_power_error {
                    self.afg_power = requested;
                }
                (0, Handled)
            }
            (0xF06, NID_DAC) => (u32::from(self.converter_stream_channel), Handled),
            (0x706, NID_DAC) => {
                self.converter_stream_channel = payload;
                (0, Handled)
            }
            (0xF07, NID_PIN) => (u32::from(self.pin_control), Handled),
            (0x707, NID_PIN) => {
                self.pin_control = payload & PIN_CONTROL_OUT_ENABLE;
                (0, Handled)
            }
            (0xF1C, NID_PIN) => (self.pin_config_default, Handled),
            (0x71C..=0x71F, NID_PIN) => {
                Self::set_byte(&mut self.pin_config_default, id - 0x71C, payload);
                (0, Handled)
            }
            (0xF20, NID_AFG) => (self.subsystem_id, Handled),
            (0x720..=0x723, NID_AFG) => {
                Self::set_byte(&mut self.subsystem_id, id - 0x720, payload);
                (0, Handled)
            }
            (0xF2D, NID_DAC) => (u32::from(self.converter_channel_count), Handled),
            (0x72D, NID_DAC) => {
                self.converter_channel_count = payload;
                (0, Handled)
            }
            // Function Reset (section 7.3.3.33): acknowledged, then the AFG controls reset.
            (0x7FF, NID_AFG) => {
                self.reset();
                (0, Handled)
            }
            _ => (0, Unsupported),
        }
    }

    fn set_byte(register: &mut u32, index: u32, value: u8) {
        let shift = index * 8;
        *register = (*register & !(0xFF << shift)) | (u32::from(value) << shift);
    }

    /// Get Parameter (verb F00h). `Some(0)` for a parameter the node has not (an absent
    /// capability, section 7.3.6); `None` for a node that does not exist.
    fn parameter(nid: u8, parameter: u8) -> Option<u32> {
        let value = match (nid, parameter) {
            (NID_ROOT, 0x00) => HDA_CODEC_VENDOR_DEVICE_ID,
            (NID_ROOT, 0x02) => REVISION_ID,
            (NID_ROOT, 0x04) => ROOT_SUBORDINATES,
            (NID_AFG, 0x04) => AFG_SUBORDINATES,
            (NID_AFG, 0x05) => FUNCTION_GROUP_AUDIO,
            (NID_AFG, 0x08) => AFG_CAPABILITIES,
            (NID_AFG | NID_DAC, 0x0A) => PCM_SIZE_RATES,
            (NID_AFG | NID_DAC, 0x0B) => STREAM_FORMATS,
            (NID_AFG, 0x0F) => AFG_POWER_STATES,
            (NID_DAC, 0x09) => DAC_WIDGET_CAPS,
            (NID_PIN, 0x09) => PIN_WIDGET_CAPS,
            (NID_PIN, 0x0C) => PIN_CAPS,
            (NID_PIN, 0x0E) => PIN_CONNECTION_LIST_LENGTH,
            (NID_ROOT..=NID_PIN, _) => 0,
            _ => return None,
        };
        Some(value)
    }
}
