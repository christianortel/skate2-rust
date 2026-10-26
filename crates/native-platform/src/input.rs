//! Owned observations from Windows XInput 1.4. No title pointers or synthetic
//! device identity cross this boundary. These calls do not establish sign-in.
//! <https://learn.microsoft.com/windows/win32/api/xinput/nf-xinput-xinputgetstate>
//! <https://learn.microsoft.com/windows/win32/api/xinput/nf-xinput-xinputgetcapabilities>
//! <https://learn.microsoft.com/windows/win32/api/xinput/nf-xinput-xinputsetstate>

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gamepad {
    pub buttons: u16,
    pub left_trigger: u8,
    pub right_trigger: u8,
    pub left_x: i16,
    pub left_y: i16,
    pub right_x: i16,
    pub right_y: i16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct State {
    pub packet_number: u32,
    pub gamepad: Gamepad,
}

/// The only capability fields consumed by the bounded title callers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capabilities {
    pub device_type: u8,
    pub subtype: u8,
    pub flags: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Vibration {
    pub left_motor: u16,
    pub right_motor: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputError {
    /// The nonzero status returned directly by XInput, not GetLastError.
    NativeStatus(u32),
    InvalidUserIndex,
    UnsupportedPlatform,
}

fn validate_user(user: u32) -> Result<(), InputError> {
    if user > 3 {
        Err(InputError::InvalidUserIndex)
    } else {
        Ok(())
    }
}

pub fn state(user: u32) -> Result<State, InputError> {
    validate_user(user)?;
    platform::state(user)
}

/// Gamepad queries only; capabilities are observed for the actual device.
pub fn capabilities(user: u32) -> Result<Capabilities, InputError> {
    validate_user(user)?;
    platform::capabilities(user)
}

/// Sends the actual motor request. Callers must not use this for hardware tests.
pub fn set_vibration(user: u32, value: Vibration) -> Result<(), InputError> {
    validate_user(user)?;
    platform::set_vibration(user, value)
}

#[cfg(windows)]
mod platform {
    use super::*;
    use windows_sys::Win32::UI::Input::XboxController::{
        XINPUT_CAPABILITIES, XINPUT_FLAG_GAMEPAD, XINPUT_STATE, XINPUT_VIBRATION,
        XInputGetCapabilities, XInputGetState, XInputSetState,
    };

    fn status(code: u32) -> Result<(), InputError> {
        if code == 0 {
            Ok(())
        } else {
            Err(InputError::NativeStatus(code))
        }
    }

    pub(super) fn state(user: u32) -> Result<State, InputError> {
        let mut value = XINPUT_STATE::default();
        // SAFETY: validated index and live aligned native output. XInput retains
        // no pointer. Output is inspected only after the direct status is zero.
        status(unsafe { XInputGetState(user, &mut value) })?;
        let pad = value.Gamepad;
        Ok(State {
            packet_number: value.dwPacketNumber,
            gamepad: Gamepad {
                buttons: pad.wButtons,
                left_trigger: pad.bLeftTrigger,
                right_trigger: pad.bRightTrigger,
                left_x: pad.sThumbLX,
                left_y: pad.sThumbLY,
                right_x: pad.sThumbRX,
                right_y: pad.sThumbRY,
            },
        })
    }

    pub(super) fn capabilities(user: u32) -> Result<Capabilities, InputError> {
        let mut value = XINPUT_CAPABILITIES::default();
        // SAFETY: validated index, documented gamepad flag, live native output.
        // The full native structure stays local; no host layout is copied out.
        status(unsafe { XInputGetCapabilities(user, XINPUT_FLAG_GAMEPAD, &mut value) })?;
        Ok(Capabilities {
            device_type: value.Type,
            subtype: value.SubType,
            flags: value.Flags,
        })
    }

    pub(super) fn set_vibration(user: u32, value: Vibration) -> Result<(), InputError> {
        let value = XINPUT_VIBRATION {
            wLeftMotorSpeed: value.left_motor,
            wRightMotorSpeed: value.right_motor,
        };
        // SAFETY: validated index and a live initialized native input structure;
        // XInput consumes the motor request without retaining this pointer.
        status(unsafe { XInputSetState(user, &value) })
    }
}

#[cfg(not(windows))]
mod platform {
    use super::*;
    pub(super) fn state(_: u32) -> Result<State, InputError> {
        Err(InputError::UnsupportedPlatform)
    }
    pub(super) fn capabilities(_: u32) -> Result<Capabilities, InputError> {
        Err(InputError::UnsupportedPlatform)
    }
    pub(super) fn set_vibration(_: u32, _: Vibration) -> Result<(), InputError> {
        Err(InputError::UnsupportedPlatform)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_indices_never_query_or_send_to_hardware() {
        for user in [4, u32::MAX] {
            assert_eq!(state(user), Err(InputError::InvalidUserIndex));
            assert_eq!(capabilities(user), Err(InputError::InvalidUserIndex));
            assert_eq!(
                set_vibration(
                    user,
                    Vibration {
                        left_motor: 0,
                        right_motor: 0
                    }
                ),
                Err(InputError::InvalidUserIndex)
            );
        }
    }
}
