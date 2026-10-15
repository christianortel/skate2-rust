//! Checked initialization of the reached eight-byte guest ANSI descriptor.
//! The source stays in guest memory; no character conversion or allocation occurs.
use ppc_runtime::{Fault, GuestAddr, Machine};

pub fn initialize_ansi(
    machine: &mut Machine,
    destination: u32,
    source: u32,
    target: u32,
) -> Result<(), Fault> {
    machine
        .memory
        .validate_range(GuestAddr(destination), 8, 4)?;
    let mut length = 0_u16;
    if source != 0 {
        loop {
            let address = source
                .checked_add(u32::from(length))
                .ok_or(Fault::ServiceUnavailable { target })?;
            if machine.memory.read::<1>(GuestAddr(address), 1)? == [0] {
                break;
            }
            // Long-string truncation varies between implementations. Only the
            // representable, terminated form is supported by this boot boundary.
            if length == u16::MAX - 1 {
                return Err(Fault::ServiceUnavailable { target });
            }
            length += 1;
        }
    }
    let maximum = if source == 0 { 0 } else { length + 1 };
    let mut descriptor = [0; 8];
    descriptor[..2].copy_from_slice(&length.to_be_bytes());
    descriptor[2..4].copy_from_slice(&maximum.to_be_bytes());
    descriptor[4..].copy_from_slice(&source.to_be_bytes());
    machine.memory.write(GuestAddr(destination), descriptor, 4)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(source: Vec<u8>) -> Machine {
        let mut machine = Machine::default();
        machine
            .memory
            .map(GuestAddr(0x1000), vec![0xa5; 8])
            .unwrap();
        machine.memory.map(GuestAddr(0x2000), source).unwrap();
        machine
    }

    #[test]
    fn names_are_counted_in_bytes_and_keep_the_original_buffer() {
        let mut machine = fixture(b"NativeName\0remaining".to_vec());
        initialize_ansi(&mut machine, 0x1000, 0x2000, 0x9000).unwrap();
        assert_eq!(
            machine.memory.read::<8>(GuestAddr(0x1000), 4).unwrap(),
            [0, 10, 0, 11, 0, 0, 0x20, 0]
        );
        assert_eq!(
            machine.memory.read::<20>(GuestAddr(0x2000), 1).unwrap(),
            *b"NativeName\0remaining"
        );
    }

    #[test]
    fn null_and_empty_have_different_maximum_lengths() {
        let mut machine = fixture(vec![0]);
        initialize_ansi(&mut machine, 0x1000, 0, 0x9000).unwrap();
        assert_eq!(
            machine.memory.read::<8>(GuestAddr(0x1000), 4).unwrap(),
            [0; 8]
        );
        initialize_ansi(&mut machine, 0x1000, 0x2000, 0x9000).unwrap();
        assert_eq!(
            machine.memory.read::<8>(GuestAddr(0x1000), 4).unwrap(),
            [0, 0, 0, 1, 0, 0, 0x20, 0]
        );
    }

    #[test]
    fn bad_ranges_and_unterminated_sources_leave_destination_intact() {
        let mut machine = fixture(b"no terminator".to_vec());
        assert!(initialize_ansi(&mut machine, 0x1000, 0x2000, 0x9000).is_err());
        assert!(initialize_ansi(&mut machine, 0x1004, 0, 0x9000).is_err());
        assert!(initialize_ansi(&mut machine, 0x1001, 0, 0x9000).is_err());
        assert_eq!(
            machine.memory.read::<8>(GuestAddr(0x1000), 4).unwrap(),
            [0xa5; 8]
        );
    }

    #[test]
    fn maximum_representable_length_works_but_overflow_is_not_guessed() {
        let mut bytes = vec![b'x'; 65535];
        bytes[65534] = 0;
        let mut machine = fixture(bytes);
        initialize_ansi(&mut machine, 0x1000, 0x2000, 0x9000).unwrap();
        assert_eq!(
            machine.memory.read::<4>(GuestAddr(0x1000), 4).unwrap(),
            [0xff, 0xfe, 0xff, 0xff]
        );
        machine
            .memory
            .write(GuestAddr(0x2000 + 65534), *b"x", 1)
            .unwrap();
        let before = machine.memory.read::<8>(GuestAddr(0x1000), 4).unwrap();
        assert!(initialize_ansi(&mut machine, 0x1000, 0x2000, 0x9000).is_err());
        assert_eq!(
            machine.memory.read::<8>(GuestAddr(0x1000), 4).unwrap(),
            before
        );
    }
}
