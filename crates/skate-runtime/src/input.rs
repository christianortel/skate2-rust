//! Caller-bound Windows input subset. No connected device is synthesized.
//! XAM400/401/402 are capabilities/state/rumble, respectively. The normal
//! capabilities caller reads SubType even on failure; that failure route must
//! stop because mapped stack bytes have no initialization provenance.

use native_platform::input::{self as host, Capabilities, InputError, State, Vibration};
use ppc_runtime::{Fault, GuestAddr, Machine};
use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum NativeInputKind {
    Capabilities,
    State,
    Vibration,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct NativeInputReceipt {
    pub source: &'static str,
    pub kind: NativeInputKind,
    pub caller_pc: u32,
    pub caller_word: u32,
    pub user_index: u32,
    pub buffer_address: u32,
    pub native_status: u32,
    pub published_bytes: usize,
    pub status_return_allowed: bool,
}

trait InputApi {
    fn state(&mut self, user: u32) -> Result<State, InputError>;
    fn capabilities(&mut self, user: u32) -> Result<Capabilities, InputError>;
    fn vibration(&mut self, user: u32, value: Vibration) -> Result<(), InputError>;
}
struct WindowsInput;
impl InputApi for WindowsInput {
    fn state(&mut self, user: u32) -> Result<State, InputError> {
        host::state(user)
    }
    fn capabilities(&mut self, user: u32) -> Result<Capabilities, InputError> {
        host::capabilities(user)
    }
    fn vibration(&mut self, user: u32, value: Vibration) -> Result<(), InputError> {
        host::set_vibration(user, value)
    }
}

fn unavailable(target: u32) -> Fault {
    Fault::ServiceUnavailable { target }
}
fn reg(m: &Machine, r: usize, target: u32) -> Result<u32, Fault> {
    m.require_known_gprs(1 << r)?;
    let raw = m.ctx.gpr[r];
    let value = raw as u32;
    if raw != u64::from(value) && raw != value as i32 as i64 as u64 {
        return Err(unavailable(target));
    }
    Ok(value)
}
fn branch(pc: u32, target: u32, link: bool) -> u32 {
    (18 << 26) | (target.wrapping_sub(pc) & 0x03ff_fffc) | u32::from(link)
}
fn check_word(m: &Machine, pc: u32, expected: u32, target: u32) -> Result<(), Fault> {
    if m.memory.load_u32(GuestAddr(pc))? != expected {
        return Err(unavailable(target));
    }
    Ok(())
}

struct Request {
    kind: NativeInputKind,
    pc: u32,
    caller_word: u32,
    user: u32,
    buffer: u32,
    capabilities_error_is_live: bool,
    vibration: Option<Vibration>,
}
fn prepare(m: &Machine, ordinal: u16, target: u32) -> Result<Request, Fault> {
    if !m.exclusive_single_thread {
        return Err(unavailable(target));
    }
    let expected_target = match ordinal {
        400 => 0x82d0_836c,
        401 => 0x82d0_837c,
        402 => 0x82d0_838c,
        _ => return Err(unavailable(target)),
    };
    if target != expected_target {
        return Err(unavailable(target));
    }
    let sp = reg(m, 1, target)?;
    let user = reg(m, 3, target)?;
    let flags = reg(m, 4, target)?;
    let buffer = reg(m, 5, target)?;
    if user > 3 || buffer == 0 {
        return Err(unavailable(target));
    }
    let pc = m.last_pc.ok_or_else(|| unavailable(target))?;
    let (kind, offset, bytes, error_live) = match (ordinal, pc) {
        (401, 0x82c7_24f8) => {
            if m.ctx.lr != 0x827b_8614 || flags != 1 {
                return Err(unavailable(target));
            }
            // Verify the original wrapper's move, constant flag and tail call.
            check_word(
                m,
                pc - 8,
                (31 << 26) | (4 << 21) | (5 << 16) | (4 << 11) | (444 << 1),
                target,
            )?;
            check_word(m, pc - 4, (14 << 26) | (4 << 21) | 1, target)?;
            check_word(m, pc, branch(pc, target, false), target)?;
            check_word(m, 0x827b_8610, branch(0x827b_8610, pc - 8, true), target)?;
            let object = reg(m, 31, target)?;
            let field = object.checked_add(8).ok_or_else(|| unavailable(target))?;
            if m.memory.load_u32(GuestAddr(field))? != user {
                return Err(unavailable(target));
            }
            (NativeInputKind::State, 80, 16, false)
        }
        (400, 0x82c7_24e8) => {
            if m.ctx.lr != 0x827b_86c8 || flags != 1 {
                return Err(unavailable(target));
            }
            check_word(m, pc, branch(pc, target, false), target)?;
            check_word(m, 0x827b_86c4, branch(0x827b_86c4, pc, true), target)?;
            let object = reg(m, 30, target)?;
            let field = object.checked_add(8).ok_or_else(|| unavailable(target))?;
            if m.memory.load_u32(GuestAddr(field))? != user {
                return Err(unavailable(target));
            }
            (NativeInputKind::Capabilities, 96, 4, true)
        }
        (400, 0x82c7_2558) | (402, 0x82c7_25ac) => {
            if m.ctx.lr != u64::from(pc + 4) || reg(m, 30, target)? != user {
                return Err(unavailable(target));
            }
            check_word(m, pc, branch(pc, target, true), target)?;
            check_word(
                m,
                0x827b_8670,
                branch(0x827b_8670, 0x82c7_2500, true),
                target,
            )?;
            let saved_lr = sp.checked_add(136).ok_or_else(|| unavailable(target))?;
            if m.memory.load_u32(GuestAddr(saved_lr))? != 0x827b_8674 {
                return Err(unavailable(target));
            }
            if ordinal == 400 {
                if flags != 1 {
                    return Err(unavailable(target));
                }
                (NativeInputKind::Capabilities, 96, 4, false)
            } else {
                if flags != 0 {
                    return Err(unavailable(target));
                }
                for r in 6..=8 {
                    if reg(m, r, target)? != 0 {
                        return Err(unavailable(target));
                    }
                }
                (NativeInputKind::Vibration, 80, 4, false)
            }
        }
        _ => return Err(unavailable(target)),
    };
    if sp.checked_add(offset) != Some(buffer) {
        return Err(unavailable(target));
    }
    m.memory.validate_range(GuestAddr(buffer), bytes, 4)?;
    let vibration = if kind == NativeInputKind::Vibration {
        let bytes = m.memory.read::<4>(GuestAddr(buffer), 4)?;
        Some(Vibration {
            left_motor: u16::from_be_bytes([bytes[0], bytes[1]]),
            right_motor: u16::from_be_bytes([bytes[2], bytes[3]]),
        })
    } else {
        None
    };
    Ok(Request {
        kind,
        pc,
        caller_word: m.memory.load_u32(GuestAddr(pc))?,
        user,
        buffer,
        capabilities_error_is_live: error_live,
        vibration,
    })
}

fn state_bytes(value: State) -> [u8; 16] {
    let mut bytes = [0; 16];
    bytes[..4].copy_from_slice(&value.packet_number.to_be_bytes());
    bytes[4..6].copy_from_slice(&value.gamepad.buttons.to_be_bytes());
    bytes[6] = value.gamepad.left_trigger;
    bytes[7] = value.gamepad.right_trigger;
    for (offset, axis) in [
        (8, value.gamepad.left_x),
        (10, value.gamepad.left_y),
        (12, value.gamepad.right_x),
        (14, value.gamepad.right_y),
    ] {
        bytes[offset..offset + 2].copy_from_slice(&axis.to_be_bytes());
    }
    bytes
}

fn capability_bytes(value: Capabilities) -> [u8; 4] {
    let flags = value.flags.to_be_bytes();
    [value.device_type, value.subtype, flags[0], flags[1]]
}

pub(super) fn service(
    m: &mut Machine,
    ordinal: u16,
    target: u32,
) -> Result<NativeInputReceipt, Fault> {
    service_with(m, ordinal, target, &mut WindowsInput)
}
fn service_with(
    m: &mut Machine,
    ordinal: u16,
    target: u32,
    api: &mut impl InputApi,
) -> Result<NativeInputReceipt, Fault> {
    let request = prepare(m, ordinal, target)?;
    let mut published = 0;
    let result = match request.kind {
        NativeInputKind::State => api.state(request.user).map(|value| {
            let bytes = state_bytes(value);
            // Validated complete output under exclusive ownership before query.
            m.memory.write(GuestAddr(request.buffer), bytes, 4)?;
            published = bytes.len();
            Ok(())
        }),
        NativeInputKind::Capabilities => api.capabilities(request.user).map(|value| {
            m.memory
                .write(GuestAddr(request.buffer), capability_bytes(value), 4)?;
            published = 4;
            Ok(())
        }),
        NativeInputKind::Vibration => api
            .vibration(request.user, request.vibration.expect("prepared input"))
            .map(|()| Ok(())),
    };
    let status = match result {
        Ok(write) => {
            write?;
            0
        }
        Err(InputError::NativeStatus(status)) if status != 0 => status,
        Err(_) => return Err(unavailable(target)),
    };
    Ok(NativeInputReceipt {
        source: "actual Windows XInput1.4; no sign-in or device identity policy",
        kind: request.kind,
        caller_pc: request.pc,
        caller_word: request.caller_word,
        user_index: request.user,
        buffer_address: request.buffer,
        native_status: status,
        published_bytes: published,
        status_return_allowed: status == 0 || !request.capabilities_error_is_live,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use native_platform::input::Gamepad;

    // This double emits errors only. It never models a connected controller.
    struct ErrorOnlyApi {
        queries: usize,
        vibration: Option<Vibration>,
    }
    impl InputApi for ErrorOnlyApi {
        fn state(&mut self, _: u32) -> Result<State, InputError> {
            self.queries += 1;
            Err(InputError::NativeStatus(1167))
        }
        fn capabilities(&mut self, _: u32) -> Result<Capabilities, InputError> {
            self.queries += 1;
            Err(InputError::NativeStatus(1167))
        }
        fn vibration(&mut self, _: u32, value: Vibration) -> Result<(), InputError> {
            self.queries += 1;
            self.vibration = Some(value);
            Err(InputError::NativeStatus(1167))
        }
    }
    fn fixture(ordinal: u16) -> (Machine, u32, ErrorOnlyApi) {
        let mut m = Machine::default();
        m.exclusive_single_thread = true;
        m.ctx.gpr[1] = 0x1000;
        m.ctx.gpr[3] = 2;
        m.ctx.gpr[4] = u64::from(ordinal != 402);
        m.ctx.gpr[5] = if ordinal == 400 { 0x1060 } else { 0x1050 };
        m.ctx.gpr[30] = if ordinal == 400 { 0x2000 } else { 2 };
        m.ctx.gpr[31] = 0x2000;
        m.memory.map(GuestAddr(0x1000), vec![0xa5; 256]).unwrap();
        m.memory.map(GuestAddr(0x2000), vec![0; 16]).unwrap();
        m.memory.store_u32(GuestAddr(0x2008), 2).unwrap();
        let (pc, lr, target, caller, wrapper) = match ordinal {
            400 => (
                0x82c7_24e8,
                0x827b_86c8,
                0x82d0_836c,
                0x827b_86c4,
                0x82c7_24e8,
            ),
            401 => (
                0x82c7_24f8,
                0x827b_8614,
                0x82d0_837c,
                0x827b_8610,
                0x82c7_24f0,
            ),
            _ => (
                0x82c7_25ac,
                0x82c7_25b0,
                0x82d0_838c,
                0x827b_8670,
                0x82c7_2500,
            ),
        };
        m.last_pc = Some(pc);
        m.ctx.lr = lr;
        m.memory
            .map(
                GuestAddr(pc),
                branch(pc, target, ordinal == 402).to_be_bytes().to_vec(),
            )
            .unwrap();
        m.memory
            .map(
                GuestAddr(caller),
                branch(caller, wrapper, true).to_be_bytes().to_vec(),
            )
            .unwrap();
        if ordinal == 401 {
            m.memory
                .map(
                    GuestAddr(pc - 8),
                    ((31_u32 << 26) | (4 << 21) | (5 << 16) | (4 << 11) | (444 << 1))
                        .to_be_bytes()
                        .to_vec(),
                )
                .unwrap();
            m.memory
                .map(
                    GuestAddr(pc - 4),
                    ((14_u32 << 26) | (4 << 21) | 1).to_be_bytes().to_vec(),
                )
                .unwrap();
        }
        if ordinal == 402 {
            m.memory.store_u32(GuestAddr(0x1088), 0x827b_8674).unwrap();
            m.memory
                .write(GuestAddr(0x1050), [0x12, 0x34, 0xab, 0xcd], 4)
                .unwrap();
        }
        (
            m,
            target,
            ErrorOnlyApi {
                queries: 0,
                vibration: None,
            },
        )
    }
    #[test]
    fn native_input_state_wire_codec_uses_exact_widths_and_signed_axes() {
        // Pure codec example, never mapped as a successful device observation.
        let bytes = state_bytes(State {
            packet_number: 0x12345678,
            gamepad: Gamepad {
                buttons: 0x8101,
                left_trigger: 0x12,
                right_trigger: 0x34,
                left_x: i16::MIN,
                left_y: -1,
                right_x: 0,
                right_y: i16::MAX,
            },
        });
        assert_eq!(
            bytes,
            [
                0x12, 0x34, 0x56, 0x78, 0x81, 0x01, 0x12, 0x34, 0x80, 0, 0xff, 0xff, 0, 0, 0x7f,
                0xff
            ]
        );
        assert_eq!(
            capability_bytes(Capabilities {
                device_type: 1,
                subtype: 7,
                flags: 0x1234
            }),
            [1, 7, 0x12, 0x34]
        );
    }
    #[test]
    fn native_input_error_only_queries_preserve_outputs_and_capabilities_gate() {
        for ordinal in [400, 401, 402] {
            let (mut m, target, mut api) = fixture(ordinal);
            let before = m.memory.read::<256>(GuestAddr(0x1000), 4).unwrap();
            let registers = m.ctx.gpr;
            let receipt = service_with(&mut m, ordinal, target, &mut api).unwrap();
            assert_eq!(receipt.native_status, 1167);
            assert_eq!(receipt.published_bytes, 0);
            assert_eq!(receipt.status_return_allowed, ordinal != 400);
            assert_eq!(m.memory.read::<256>(GuestAddr(0x1000), 4).unwrap(), before);
            assert_eq!(m.ctx.gpr, registers);
            assert_eq!(api.queries, 1);
            if ordinal == 402 {
                assert_eq!(
                    api.vibration,
                    Some(Vibration {
                        left_motor: 0x1234,
                        right_motor: 0xabcd
                    })
                );
            }
        }
    }
    #[test]
    fn native_input_compatibility_capabilities_error_has_no_live_output_read() {
        let (mut m, _, mut api) = fixture(402);
        let target = 0x82d0_836c;
        m.ctx.gpr[4] = 1;
        m.ctx.gpr[5] = 0x1060;
        m.last_pc = Some(0x82c7_2558);
        m.ctx.lr = 0x82c7_255c;
        m.memory
            .map(
                GuestAddr(0x82c7_2558),
                branch(0x82c7_2558, target, true).to_be_bytes().to_vec(),
            )
            .unwrap();
        let before = m.memory.read::<256>(GuestAddr(0x1000), 4).unwrap();
        let receipt = service_with(&mut m, 400, target, &mut api).unwrap();
        assert!(receipt.status_return_allowed);
        assert_eq!(receipt.native_status, 1167);
        assert_eq!(receipt.published_bytes, 0);
        assert_eq!(api.queries, 1);
        assert_eq!(m.memory.read::<256>(GuestAddr(0x1000), 4).unwrap(), before);
    }
    #[test]
    fn native_input_rumble_unknown_extra_argument_prevents_native_send() {
        let (mut m, target, mut api) = fixture(402);
        m.invalidate_gpr(6, 0x9000);
        assert!(matches!(
            service_with(&mut m, 402, target, &mut api),
            Err(Fault::UnknownGpr { register: 6, .. })
        ));
        assert_eq!(api.queries, 0);
        assert_eq!(api.vibration, None);
    }
    #[test]
    fn native_input_rejects_unknown_or_mismatched_source_before_observation() {
        for bad in 0..9 {
            let (mut m, target, mut api) = fixture(401);
            match bad {
                0 => m.exclusive_single_thread = false,
                1 => m.ctx.lr += 4,
                2 => m.ctx.gpr[4] = 0,
                3 => m.ctx.gpr[5] += 4,
                4 => m.ctx.gpr[3] = 4,
                5 => m.invalidate_gpr(31, 0x9000),
                6 => m.memory.store_u32(GuestAddr(0x827b_8610), 0).unwrap(),
                7 => m.ctx.gpr[1] = 0xffff_ffff_0000_1000,
                _ => {
                    m.ctx.gpr[1] = 0x3000;
                    m.ctx.gpr[5] = 0x3050;
                }
            }
            let before = m.memory.read::<256>(GuestAddr(0x1000), 4).unwrap();
            assert!(service_with(&mut m, 401, target, &mut api).is_err());
            assert_eq!(api.queries, 0);
            assert_eq!(m.memory.read::<256>(GuestAddr(0x1000), 4).unwrap(), before);
        }
    }
}
