//! Owned native-PC profile bindings and exact constructor queries for vacant
//! title-user slots. A native profile key is never an Xbox XUID or evidence of
//! Xbox/Live sign-in. Occupied-slot guest mappings remain unavailable.
//!
//! Original 828DCCF0/82C6FEC8 prove the two supported query consumers. On failed
//! XUID lookup the original constructor clears its own 8B destination before
//! using it, so this bounded negative service leaves that destination untouched.
//! The reached achievement request also handles an absent local profile with
//! a declared native-port Win32 error. Its whole failure consumer bypasses both
//! output locals. No achievement enumerator or progression is fabricated.
use crate::{NativeKernel, ServiceOutput};
use ppc_runtime::{Fault, GuestAddr, Machine};
use serde::Serialize;
use std::{
    io,
    sync::atomic::{AtomicU64, Ordering},
};

const SIGNIN: u32 = 0x82d0_807c;
const XUID: u32 = 0x82d0_814c;
const NO_SUCH_USER: u32 = 0x8007_0525;
const NO_SUCH_USER_CODE: u32 = 1317;
static NEXT_REGISTRY: AtomicU64 = AtomicU64::new(1);

/// An opaque identity supplied by a frontend that owns an existing PC profile.
/// It is not a file path, display name, console account or guest XUID. Merely
/// binding one cannot enable an unimplemented guest sign-in/identity mapping.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct NativePcProfileKey(String);

impl NativePcProfileKey {
    pub fn new(key: String) -> io::Result<Self> {
        if key.is_empty()
            || key.len() > 128
            || !key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "native profile key must be 1..128 ASCII letters, digits, hyphens or underscores",
            ));
        }
        Ok(Self(key))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct NativeTitleUsersSnapshot {
    pub registry_id: u64,
    pub generation: u64,
    pub successful_queries: u64,
    pub slots: [Option<NativePcProfileKey>; 4],
    pub guest_coverage: &'static str,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "operation")]
pub enum NativeTitleUserReceipt {
    SigninState {
        registry_id: u64,
        generation: u64,
        observation_sequence: u64,
        user_index: u32,
        registered_native_profile: bool,
        signin_state: u32,
        guest_output_bytes: usize,
    },
    XuidUnavailable {
        registry_id: u64,
        generation: u64,
        observation_sequence: u64,
        user_index: u32,
        type_mask: u32,
        reason: &'static str,
        hresult: u32,
        output_address: u32,
        guest_output_bytes: usize,
        output_coverage: &'static str,
    },
    AchievementEnumeratorUnavailable {
        registry_id: u64,
        generation: u64,
        observation_sequence: u64,
        title_selector: u32,
        user_index: u32,
        requested_xuid: u64,
        detail_flags: u32,
        starting_index: u32,
        requested_count: u32,
        buffer_size_output_address: u32,
        handle_output_address: u32,
        result: u32,
        guest_output_bytes: usize,
        enumerator_created: bool,
        policy: &'static str,
    },
}

pub(super) struct NativeTitleUsers {
    id: u64,
    generation: u64,
    queries: u64,
    slots: [Option<NativePcProfileKey>; 4],
}

impl NativeTitleUsers {
    fn new() -> io::Result<Self> {
        let id = NEXT_REGISTRY
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .map_err(|_| io::Error::other("native user registry identity exhausted"))?;
        Ok(Self {
            id,
            generation: 0,
            queries: 0,
            slots: [None, None, None, None],
        })
    }

    fn snapshot(&self) -> NativeTitleUsersSnapshot {
        NativeTitleUsersSnapshot {
            registry_id: self.id,
            generation: self.generation,
            successful_queries: self.queries,
            slots: self.slots.clone(),
            guest_coverage: "Reached vacant-slot constructor, NetConn poll and achievement queries: NotSignedIn0, NoSuchUser HRESULT or Win32 absent-user error; no guest mapping for native-bound profiles, Xbox/Live identity or achievement enumerator",
        }
    }

    fn bind(&mut self, index: u32, key: NativePcProfileKey) -> io::Result<()> {
        let slot = usize::try_from(index)
            .ok()
            .filter(|i| *i < 4)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "user slot outside0..3"))?;
        if self.slots[slot].is_some() || self.slots.iter().flatten().any(|k| *k == key) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "native profile or slot already bound",
            ));
        }
        let next = self
            .generation
            .checked_add(1)
            .ok_or_else(|| io::Error::other("native user generation exhausted"))?;
        self.slots[slot] = Some(key);
        self.generation = next;
        Ok(())
    }

    fn unbind(&mut self, index: u32) -> io::Result<NativePcProfileKey> {
        let slot = usize::try_from(index)
            .ok()
            .filter(|i| *i < 4)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "user slot outside0..3"))?;
        if self.slots[slot].is_none() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "native user slot vacant",
            ));
        }
        let next = self
            .generation
            .checked_add(1)
            .ok_or_else(|| io::Error::other("native user generation exhausted"))?;
        let key = self.slots[slot].take().expect("validated occupied slot");
        self.generation = next;
        Ok(key)
    }
}

fn unavailable(target: u32) -> Fault {
    Fault::ServiceUnavailable { target }
}

fn word(machine: &Machine, register: usize, target: u32) -> Result<u32, Fault> {
    machine.require_known_gprs(1 << register)?;
    let raw = machine.ctx.gpr[register];
    let low = raw as u32;
    if raw != u64::from(low) && raw != low as i32 as i64 as u64 {
        return Err(unavailable(target));
    }
    Ok(low)
}

fn equal_address(raw: u64, expected: u32) -> bool {
    raw == u64::from(expected) || raw == expected as i32 as i64 as u64
}

impl NativeKernel {
    /// Explicitly create an empty native title-user registry. No host account,
    /// guest profile, XUID, sign-in or platform event is inferred or fabricated.
    pub fn enable_native_title_users(&mut self) -> io::Result<()> {
        if self.title_users.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "native title-user provider already bound",
            ));
        }
        self.title_users = Some(NativeTitleUsers::new()?);
        Ok(())
    }

    pub fn native_title_users_snapshot(&self) -> Option<NativeTitleUsersSnapshot> {
        self.title_users.as_ref().map(NativeTitleUsers::snapshot)
    }

    /// Bind an existing frontend-owned PC profile key. Guest mappings for an
    /// occupied slot remain unavailable until separately implemented; this API
    /// does not synthesize Xbox sign-in or a guest identity from an opaque key.
    pub fn bind_native_local_profile(
        &mut self,
        index: u32,
        key: NativePcProfileKey,
    ) -> io::Result<()> {
        self.title_users
            .as_mut()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "native users not bound"))?
            .bind(index, key)
    }

    pub fn unbind_native_local_profile(&mut self, index: u32) -> io::Result<NativePcProfileKey> {
        self.title_users
            .as_mut()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "native users not bound"))?
            .unbind(index)
    }

    fn achievement_enumerator_context(
        &self,
        machine: &Machine,
        target: u32,
    ) -> Result<[u32; 8], Fault> {
        machine.require_known_gprs((0xff << 3) | (1 << 1) | (1 << 13))?;
        let current = self.thread_objects.validate_current(machine, target)?;
        if target != 0x82d0_813c
            || !self.thread_objects.is_initial_thread(current)
            || machine.last_pc != Some(0x82c6_feb8)
            || !equal_address(machine.ctx.lr, 0x82c6_febc)
            || machine.memory.load_u32(GuestAddr(0x82c6_feb8))? != 0x4809_8285
            || machine.memory.load_u32(GuestAddr(0x828e_bfc4))? != 0x4838_3e7d
        {
            return Err(unavailable(target));
        }
        let inputs: [u32; 8] = std::array::from_fn(|i| machine.ctx.gpr[3 + i] as u32);
        for register in [3, 4, 6, 7, 8, 9, 10] {
            word(machine, register, target)?;
        }
        // This is the exact reached current-title/local-user request. XUID is
        // validated as full64 zero, never truncated from an unknown identity.
        if inputs[..2] != [0, 0] || machine.ctx.gpr[5] != 0 || inputs[3..6] != [u32::MAX, 0, 50] {
            return Err(unavailable(target));
        }
        let stack = word(machine, 1, target)?;
        if !stack.is_multiple_of(16) || !self.virtual_memory.initial_stack_contains(stack, 464) {
            return Err(unavailable(target));
        }
        machine.memory.validate_range(GuestAddr(stack), 464, 16)?;
        if machine.memory.load_u32(GuestAddr(stack))? != stack + 160
            || machine.memory.load_u32(GuestAddr(stack + 152))? != 0x828e_bfc8
            || machine.memory.load_u32(GuestAddr(stack + 160))? != stack + 464
            || machine.memory.load_u32(GuestAddr(stack + 456))? != 0x828e_bdb4
            || inputs[6] != stack + 248
            || inputs[7] != stack + 244
        {
            return Err(unavailable(target));
        }
        // Validate both original writable cells without inspecting their old
        // uninitialized bytes. They are not used on this whole failure path.
        machine.memory.validate_range(GuestAddr(inputs[6]), 4, 4)?;
        machine.memory.validate_range(GuestAddr(inputs[7]), 4, 4)?;
        Ok(inputs)
    }

    pub(super) fn achievement_enumerator_service(
        &mut self,
        machine: &Machine,
        target: u32,
    ) -> Result<u32, Fault> {
        let inputs = self.achievement_enumerator_context(machine, target)?;
        let users = self
            .title_users
            .as_mut()
            .ok_or_else(|| unavailable(target))?;
        if users.slots[inputs[1] as usize].is_some() {
            return Err(unavailable(target));
        }
        let observation = users
            .queries
            .checked_add(1)
            .ok_or_else(|| unavailable(target))?;
        self.calls
            .last_mut()
            .expect("call recorded")
            .outputs
            .try_reserve(1)
            .map_err(|_| unavailable(target))?;
        let receipt = NativeTitleUserReceipt::AchievementEnumeratorUnavailable {
            registry_id: users.id,
            generation: users.generation,
            observation_sequence: observation,
            title_selector: inputs[0],
            user_index: inputs[1],
            requested_xuid: machine.ctx.gpr[5],
            detail_flags: inputs[3],
            starting_index: inputs[4],
            requested_count: inputs[5],
            buffer_size_output_address: inputs[6],
            handle_output_address: inputs[7],
            result: NO_SUCH_USER_CODE,
            guest_output_bytes: 0,
            enumerator_created: false,
            policy: "Native port rejects the actually vacant owned local slot with Win32 ERROR_NO_SUCH_USER before enumeration backend; console SDK validation order is not claimed",
        };
        users.queries = observation;
        self.calls
            .last_mut()
            .expect("call recorded")
            .outputs
            .push(ServiceOutput::NativeTitleUser { receipt });
        Ok(NO_SUCH_USER_CODE)
    }

    fn title_user_context(
        &self,
        machine: &Machine,
        ordinal: u16,
        target: u32,
    ) -> Result<(u32, Option<u32>), Fault> {
        let current = self.thread_objects.validate_current(machine, target)?;
        if ordinal == 528
            && target == SIGNIN
            && matches!(
                machine.ctx.lr as u32,
                0x82c6_17e8 | 0x82c6_158c | 0x82c6_1508
            )
        {
            return self.netconn_user_poll_context(machine, target, current);
        }
        if !self.thread_objects.is_initial_thread(current) {
            return Err(unavailable(target));
        }
        let (pc, instruction, lr, caller_pc, caller_word, frame_bytes) = match (ordinal, target) {
            (528, SIGNIN) => (
                0x823c_eb40,
                0x4893_953c,
                0x828d_ce1c,
                0x828d_ce18,
                0x4baf_1d29,
                128,
            ),
            (522, XUID) => (
                0x82c6_fedc,
                0x4809_8271,
                0x82c6_fee0,
                0x828d_ce2c,
                0x4839_309d,
                224,
            ),
            _ => return Err(unavailable(target)),
        };
        if machine.last_pc != Some(pc)
            || !equal_address(machine.ctx.lr, lr)
            || machine.memory.load_u32(GuestAddr(pc))? != instruction
            || machine.memory.load_u32(GuestAddr(caller_pc))? != caller_word
        {
            return Err(unavailable(target));
        }
        let stack = word(machine, 1, target)?;
        if !stack.is_multiple_of(16)
            || !self
                .virtual_memory
                .initial_stack_contains(stack, frame_bytes)
        {
            return Err(unavailable(target));
        }
        machine
            .memory
            .validate_range(GuestAddr(stack), frame_bytes, 16)?;
        let constructor_stack = if ordinal == 522 {
            let parent = stack.checked_add(96).ok_or_else(|| unavailable(target))?;
            if machine.memory.load_u32(GuestAddr(stack))? != parent
                || machine.memory.load_u32(GuestAddr(stack + 88))? != 0x828d_ce30
            {
                return Err(unavailable(target));
            }
            parent
        } else {
            stack
        };
        if machine.memory.load_u32(GuestAddr(constructor_stack))? != constructor_stack + 128
            || machine
                .memory
                .load_u32(GuestAddr(constructor_stack + 120))?
                != 0x828d_9638
        {
            return Err(unavailable(target));
        }
        let object = word(machine, 31, target)?;
        if object == 0 || !object.is_multiple_of(16) {
            return Err(unavailable(target));
        }
        machine.memory.validate_range(GuestAddr(object), 448, 16)?;
        if machine.memory.load_u32(GuestAddr(object))? != 0x8200_5c00
            || machine.memory.load_u32(GuestAddr(0x82df_2ed4))? != object
        {
            return Err(unavailable(target));
        }
        let companion = machine.memory.load_u32(GuestAddr(object + 4))?;
        if companion == 0
            || !companion.is_multiple_of(16)
            || (u64::from(object) < u64::from(companion) + 440
                && u64::from(companion) < u64::from(object) + 448)
        {
            return Err(unavailable(target));
        }
        machine
            .memory
            .validate_range(GuestAddr(companion), 440, 16)?;
        if machine.memory.load_u32(GuestAddr(companion + 112))? != object + 8 {
            return Err(unavailable(target));
        }
        let listener = machine.memory.load_u32(GuestAddr(object + 424))?;
        if !self.native_notifications_snapshot().is_some_and(|n| {
            n.listeners
                .iter()
                .any(|l| l.handle == listener && l.mask == 1 && l.maximum_version == 3)
        }) {
            return Err(unavailable(target));
        }
        let index = word(machine, 3, target)?;
        if index >= 4
            || index != word(machine, 29, target)?
            || machine.memory.load_u32(GuestAddr(companion + 304))? != index
        {
            return Err(unavailable(target));
        }
        let output = if ordinal == 522 {
            let output = word(machine, 5, target)?;
            if machine.ctx.gpr[4] != 7
                || output != object + 432
                || word(machine, 28, target)? != output
            {
                return Err(unavailable(target));
            }
            machine.memory.validate_range(GuestAddr(output), 8, 8)?;
            Some(output)
        } else {
            if word(machine, 28, target)? != object {
                return Err(unavailable(target));
            }
            None
        };
        Ok((index, output))
    }

    fn netconn_user_poll_context(
        &self,
        machine: &Machine,
        target: u32,
        current: u32,
    ) -> Result<(u32, Option<u32>), Fault> {
        // These are source API calls on the current owned four-slot registry.
        // No constructor object or unused loop register is an API input.
        let (lr, parent_pc, parent_word, frame) = match machine.ctx.lr as u32 {
            0x82c6_17e8 => (0x82c6_17e8, 0x82c6_17e4, 0x4b76_d35d, 224),
            0x82c6_158c => (0x82c6_158c, 0x82c6_1588, 0x4b76_d5b9, 112),
            0x82c6_1508 => (0x82c6_1508, 0x82c6_1504, 0x4b76_d63d, 112),
            _ => return Err(unavailable(target)),
        };
        if !machine.exclusive_single_thread
            || machine.last_pc != Some(0x823c_eb40)
            || !equal_address(machine.ctx.lr, lr)
            || machine.memory.load_u32(GuestAddr(0x823c_eb40))? != 0x4893_953c
            || machine.memory.load_u32(GuestAddr(parent_pc))? != parent_word
        {
            return Err(unavailable(target));
        }
        let stack = word(machine, 1, target)?;
        self.validate_owned_title_frame(machine, current, stack, frame, target)?;
        let index = word(machine, 3, target)?;
        if index >= 4 {
            return Err(unavailable(target));
        }
        Ok((index, None))
    }

    pub(super) fn title_user_service(
        &mut self,
        machine: &Machine,
        ordinal: u16,
        target: u32,
    ) -> Result<u32, Fault> {
        let (index, output) = self.title_user_context(machine, ordinal, target)?;
        let users = self
            .title_users
            .as_mut()
            .ok_or_else(|| unavailable(target))?;
        if users.slots[index as usize].is_some() {
            // A frontend-owned native profile cannot silently become an Xbox
            // account. Its guest mapping needs separate verified behavior.
            return Err(unavailable(target));
        }
        let observation = users
            .queries
            .checked_add(1)
            .ok_or_else(|| unavailable(target))?;
        self.calls
            .last_mut()
            .expect("call recorded")
            .outputs
            .try_reserve(1)
            .map_err(|_| unavailable(target))?;
        let (result, receipt) = match output {
            None => (
                0,
                NativeTitleUserReceipt::SigninState {
                    registry_id: users.id,
                    generation: users.generation,
                    observation_sequence: observation,
                    user_index: index,
                    registered_native_profile: false,
                    signin_state: 0,
                    guest_output_bytes: 0,
                },
            ),
            Some(address) => (
                NO_SUCH_USER,
                NativeTitleUserReceipt::XuidUnavailable {
                    registry_id: users.id,
                    generation: users.generation,
                    observation_sequence: observation,
                    user_index: index,
                    type_mask: 7,
                    reason: "No registered native profile in the queried owned slot",
                    hresult: NO_SUCH_USER,
                    output_address: address,
                    guest_output_bytes: 0,
                    output_coverage: "Exact original consumer clears its own8B destination after failed lookup; service writes no guest identity",
                },
            ),
        };
        users.queries = observation;
        self.calls
            .last_mut()
            .expect("call recorded")
            .outputs
            .push(ServiceOutput::NativeTitleUser { receipt });
        Ok(result)
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use ppc_runtime::Services;

    const STACK: u32 = 0x8000;
    const CONSTRUCTOR_STACK: u32 = STACK + 96;
    const OBJECT: u32 = 0x10000;
    const COMPANION: u32 = 0x11000;

    fn fixture() -> (Machine, NativeKernel) {
        let (mut m, mut k) = crate::tests::fixture();
        m.exclusive_single_thread = true;
        m.memory
            .map_regions_atomic(vec![
                (GuestAddr(0x6100), 0x4000_u32.to_be_bytes().to_vec()),
                (GuestAddr(0x6150), vec![0; 4]),
                (GuestAddr(0x4073), vec![1]),
                (GuestAddr(STACK), vec![0xa5; 512]),
                (GuestAddr(OBJECT), vec![0xa5; 448]),
                (GuestAddr(COMPANION), vec![0x5a; 440]),
                (GuestAddr(0x82df_2ed4), vec![0; 4]),
            ])
            .unwrap();
        for (pc, instruction) in [
            (0x82c7_0104, 0x4809_80f8_u32),
            (0x828d_cde8, 0x4839_3319),
            (0x823c_eb40, 0x4893_953c),
            (0x828d_ce18, 0x4baf_1d29),
            (0x82c6_fedc, 0x4809_8271),
            (0x828d_ce2c, 0x4839_309d),
        ] {
            m.memory
                .map(GuestAddr(pc), instruction.to_be_bytes().to_vec())
                .unwrap();
        }
        for (address, value) in [
            (OBJECT, 0x8200_5c00),
            (OBJECT + 4, COMPANION),
            (COMPANION + 112, OBJECT + 8),
            (CONSTRUCTOR_STACK, CONSTRUCTOR_STACK + 128),
            (CONSTRUCTOR_STACK + 120, 0x828d_9638),
            (STACK, CONSTRUCTOR_STACK),
            (STACK + 88, 0x828d_ce30),
        ] {
            m.memory.store_u32(GuestAddr(address), value).unwrap();
        }
        k.virtual_memory = crate::virtual_memory::NativeVirtualMemory::for_title(
            0x8200_0000,
            0x0100_0000,
            STACK,
            512,
        );
        k.imports.insert(SIGNIN, ("xam.xex".into(), 528));
        k.imports.insert(XUID, ("xam.xex".into(), 522));
        k.imports.insert(0x82d0_81fc, ("xam.xex".into(), 650));
        k.enable_native_storage_notifications().unwrap();
        m.ctx.gpr[13] = 0x6000;
        m.ctx.gpr[1] = u64::from(CONSTRUCTOR_STACK);
        m.ctx.gpr[3..5].copy_from_slice(&[1, 3]);
        m.ctx.gpr[28] = u64::from(OBJECT);
        m.ctx.gpr[31] = u64::from(OBJECT);
        m.mark_gprs_known((1 << 1) | (0b11 << 3) | (1 << 13) | (1 << 28) | (1 << 31));
        m.last_pc = Some(0x82c7_0104);
        m.ctx.lr = 0x828d_cdec;
        k.call(&mut m, 0x82d0_81fc).unwrap();
        let h = m.ctx.gpr[3] as u32;
        // These are original caller publications, not writes by either user
        // query service. Undefined state/XUID fields retain their sentinel.
        m.memory.store_u32(GuestAddr(OBJECT + 424), h).unwrap();
        m.memory.store_u32(GuestAddr(0x82df_2ed4), OBJECT).unwrap();
        query(&mut m, 528, 0);
        (m, k)
    }

    fn query(m: &mut Machine, ordinal: u16, index: u32) {
        let xuid = ordinal == 522;
        m.last_pc = Some(if xuid { 0x82c6_fedc } else { 0x823c_eb40 });
        m.ctx.lr = if xuid { 0x82c6_fee0 } else { 0x828d_ce1c };
        m.ctx.gpr[1] = u64::from(if xuid { STACK } else { CONSTRUCTOR_STACK });
        m.ctx.gpr[3] = u64::from(index);
        m.ctx.gpr[4] = 7;
        m.ctx.gpr[5] = u64::from(OBJECT + 432);
        m.ctx.gpr[28] = u64::from(if xuid { OBJECT + 432 } else { OBJECT });
        m.ctx.gpr[29] = u64::from(index);
        m.ctx.gpr[31] = u64::from(OBJECT);
        m.mark_gprs_known((1 << 1) | (0b111 << 3) | (1 << 13) | (1 << 28) | (1 << 29) | (1 << 31));
        m.memory
            .store_u32(GuestAddr(COMPANION + 304), index)
            .unwrap();
    }

    fn key(value: &str) -> NativePcProfileKey {
        NativePcProfileKey::new(value.into()).unwrap()
    }

    const ACHIEVEMENTS: u32 = 0x82d0_813c;

    fn achievement_fixture() -> (Machine, NativeKernel) {
        let (mut m, mut k) = fixture();
        for (pc, instruction) in [(0x82c6_feb8, 0x4809_8285_u32), (0x828e_bfc4, 0x4838_3e7d)] {
            m.memory
                .map(GuestAddr(pc), instruction.to_be_bytes().to_vec())
                .unwrap();
        }
        for (address, value) in [
            (STACK, STACK + 160),
            (STACK + 152, 0x828e_bfc8),
            (STACK + 160, STACK + 464),
            (STACK + 456, 0x828e_bdb4),
        ] {
            m.memory.store_u32(GuestAddr(address), value).unwrap();
        }
        k.imports.insert(ACHIEVEMENTS, ("xam.xex".into(), 750));
        achievement_context(&mut m);
        (m, k)
    }

    fn achievement_context(m: &mut Machine) {
        m.ctx.gpr[1] = u64::from(STACK);
        m.ctx.gpr[3..11].copy_from_slice(&[
            0,
            0,
            0,
            u64::MAX,
            0,
            50,
            u64::from(STACK + 248),
            u64::from(STACK + 244),
        ]);
        m.mark_gprs_known((1 << 1) | (0xff << 3) | (1 << 13));
        m.last_pc = Some(0x82c6_feb8);
        m.ctx.lr = 0x82c6_febc;
    }

    #[test]
    fn achievement_request_reports_actual_vacancy_with_eight_inputs_and_no_enumerator_or_writes() {
        let (mut m, mut k) = achievement_fixture();
        k.enable_native_title_users().unwrap();
        let objects = k.named_objects_snapshot();
        for (n, flags) in [u64::MAX, u64::from(u32::MAX)].into_iter().enumerate() {
            achievement_context(&mut m);
            m.ctx.gpr[6] = flags;
            for register in 11..13 {
                m.invalidate_gpr(register, 0x1234);
            }
            let bytes: Vec<_> = m.memory.regions().map(|(a, b)| (a, b.to_vec())).collect();
            k.call(&mut m, ACHIEVEMENTS).unwrap();
            assert_eq!(m.ctx.gpr[3], 1317);
            assert_ne!(m.ctx.gpr[3], u64::from(NO_SUCH_USER));
            assert_eq!(
                m.memory
                    .regions()
                    .map(|(a, b)| (a, b.to_vec()))
                    .collect::<Vec<_>>(),
                bytes
            );
            assert_eq!(k.named_objects_snapshot(), objects);
            let call = k.calls.last().unwrap();
            assert!(call.completed);
            assert_eq!(call.result, Some(1317));
            assert_eq!(
                call.arguments,
                [
                    Some(0),
                    Some(0),
                    Some(0),
                    Some(u32::MAX),
                    Some(0),
                    Some(50),
                    Some(STACK + 248),
                    Some(STACK + 244)
                ]
            );
            assert!(matches!(
                &call.outputs[0],
                ServiceOutput::NativeTitleUser {
                    receipt: NativeTitleUserReceipt::AchievementEnumeratorUnavailable {
                        title_selector: 0,
                        user_index: 0,
                        requested_xuid: 0,
                        detail_flags: u32::MAX,
                        starting_index: 0,
                        requested_count: 50,
                        result: 1317,
                        guest_output_bytes: 0,
                        enumerator_created: false,
                        ..
                    }
                }
            ));
            let state = k.native_title_users_snapshot().unwrap();
            assert_eq!(state.successful_queries, n as u64 + 1);
            assert_eq!(state.generation, 0);
            assert!(state.slots.iter().all(Option::is_none));
            assert_eq!(
                m.memory.read::<8>(GuestAddr(STACK + 244), 4).unwrap(),
                [0xa5; 8]
            );
        }
    }

    #[test]
    fn achievement_request_needs_explicit_registry_and_occupied_user_needs_real_backend() {
        let (mut m, mut k) = achievement_fixture();
        assert!(k.call(&mut m, ACHIEVEMENTS).is_err());
        assert!(k.native_title_users_snapshot().is_none());
        assert!(!k.calls.last().unwrap().completed);
        k.enable_native_title_users().unwrap();
        k.bind_native_local_profile(0, key("actual-pc-profile"))
            .unwrap();
        let before = k.native_title_users_snapshot();
        assert!(k.call(&mut m, ACHIEVEMENTS).is_err());
        assert_eq!(k.native_title_users_snapshot(), before);
        assert!(k.calls.last().unwrap().outputs.is_empty());
        assert!(!k.calls.last().unwrap().completed);
        k.unbind_native_local_profile(0).unwrap();
        k.bind_native_local_profile(1, key("different-user"))
            .unwrap();
        k.call(&mut m, ACHIEVEMENTS).unwrap();
        assert_eq!(m.ctx.gpr[3], 1317);
        let after = k.native_title_users_snapshot().unwrap();
        assert!(after.slots[0].is_none());
        assert!(after.slots[1].is_some());
        assert_eq!(after.successful_queries, 1);
    }

    #[test]
    fn achievement_request_rejects_unknown_actual_inputs_other_forms_and_output_aliases() {
        for case in 0..22 {
            let (mut m, mut k) = achievement_fixture();
            k.enable_native_title_users().unwrap();
            match case {
                0..8 => m.invalidate_gpr(3 + case, 0x1234),
                8 => m.ctx.gpr[3] = 1,
                9 => m.ctx.gpr[4] = 1,
                10 => m.ctx.gpr[5] = 1 << 40,
                11 => m.ctx.gpr[6] = u64::from(u32::MAX) | (1 << 40),
                12 => m.ctx.gpr[6] = 0,
                13 => m.ctx.gpr[7] = 1,
                14 => m.ctx.gpr[8] = 0,
                15 => m.ctx.gpr[8] = 51,
                16 => m.ctx.gpr[9] += 4,
                17 => m.ctx.gpr[10] = m.ctx.gpr[9],
                18 => m.ctx.gpr.swap(9, 10),
                19 => m.ctx.gpr[9] |= 1 << 40,
                20 => m.ctx.gpr[10] = 0xffff_fffc,
                _ => m.ctx.gpr[4] |= 1 << 40,
            }
            let before = k.native_title_users_snapshot();
            let regs = m.ctx.gpr;
            let bytes = m.memory.read::<512>(GuestAddr(STACK), 16).unwrap();
            assert!(k.call(&mut m, ACHIEVEMENTS).is_err(), "case{case}");
            assert_eq!(m.ctx.gpr, regs);
            assert_eq!(k.native_title_users_snapshot(), before);
            assert_eq!(m.memory.read::<512>(GuestAddr(STACK), 16).unwrap(), bytes);
            assert!(k.calls.last().unwrap().outputs.is_empty());
            assert!(!k.calls.last().unwrap().completed);
        }
    }

    #[test]
    fn achievement_request_rejects_wrong_owner_stack_caller_and_overflow_transactionally() {
        for case in 0..14 {
            let (mut m, mut k) = achievement_fixture();
            k.enable_native_title_users().unwrap();
            match case {
                0 => m.invalidate_gpr(13, 0x1234),
                1 => m.ctx.gpr[13] = 0x6200,
                2 => m.exclusive_single_thread = false,
                3 => m.ctx.lr += 4,
                4 => m.last_pc = Some(0x82c6_febc),
                5 => m.ctx.gpr[1] += 4,
                6 => m.invalidate_gpr(1, 0x1234),
                7 => {
                    k.virtual_memory = crate::virtual_memory::NativeVirtualMemory::for_title(
                        0x82000000, 0x1000000, STACK, 460,
                    )
                }
                8 => m.memory.store_u32(GuestAddr(STACK), STACK + 144).unwrap(),
                9 => m.memory.store_u32(GuestAddr(STACK + 152), 0).unwrap(),
                10 => m.memory.store_u32(GuestAddr(STACK + 456), 0).unwrap(),
                11 => m.memory.store_u32(GuestAddr(0x82c6_feb8), 0).unwrap(),
                12 => m.memory.store_u32(GuestAddr(0x828e_bfc4), 0).unwrap(),
                _ => k.title_users.as_mut().unwrap().queries = u64::MAX,
            }
            let before = k.native_title_users_snapshot();
            let regs = m.ctx.gpr;
            let bytes = m.memory.read::<512>(GuestAddr(STACK), 16).unwrap();
            assert!(k.call(&mut m, ACHIEVEMENTS).is_err(), "case{case}");
            assert_eq!(m.ctx.gpr, regs);
            assert_eq!(k.native_title_users_snapshot(), before);
            assert_eq!(m.memory.read::<512>(GuestAddr(STACK), 16).unwrap(), bytes);
            assert!(k.calls.last().unwrap().outputs.is_empty());
            assert!(!k.calls.last().unwrap().completed);
        }
    }

    #[test]
    fn owned_vacant_slots_return_negative_state_and_identity_without_any_guest_write() {
        let (mut m, mut k) = fixture();
        k.enable_native_title_users().unwrap();
        let id = k.native_title_users_snapshot().unwrap().registry_id;
        for index in 0..4 {
            for ordinal in [528, 522] {
                query(&mut m, ordinal, index);
                if ordinal == 528 {
                    for register in 4..13 {
                        m.invalidate_gpr(register, 0x1234);
                    }
                }
                let memory: Vec<_> = m.memory.regions().map(|(a, b)| (a, b.to_vec())).collect();
                k.call(&mut m, if ordinal == 528 { SIGNIN } else { XUID })
                    .unwrap();
                let call = k.calls.last().unwrap();
                assert!(call.completed);
                let snapshot = k.native_title_users_snapshot().unwrap();
                assert_eq!(snapshot.registry_id, id);
                assert_eq!(snapshot.generation, 0);
                assert_eq!(
                    snapshot.successful_queries,
                    u64::from(index) * 2 + if ordinal == 528 { 1 } else { 2 }
                );
                assert!(snapshot.slots.iter().all(Option::is_none));
                assert_eq!(
                    m.memory
                        .regions()
                        .map(|(a, b)| (a, b.to_vec()))
                        .collect::<Vec<_>>(),
                    memory
                );
                if ordinal == 528 {
                    assert_eq!(m.ctx.gpr[3], 0);
                    assert_eq!(call.arguments, [Some(index)]);
                    assert!(matches!(
                        &call.outputs[0],
                        ServiceOutput::NativeTitleUser {
                            receipt: NativeTitleUserReceipt::SigninState {
                                registered_native_profile: false,
                                signin_state: 0,
                                guest_output_bytes: 0,
                                ..
                            }
                        }
                    ));
                } else {
                    assert_eq!(m.ctx.gpr[3], u64::from(NO_SUCH_USER));
                    assert_eq!(call.arguments, [Some(index), Some(7), Some(OBJECT + 432)]);
                    assert!(matches!(
                        &call.outputs[0],
                        ServiceOutput::NativeTitleUser {
                            receipt: NativeTitleUserReceipt::XuidUnavailable {
                                hresult: NO_SUCH_USER,
                                guest_output_bytes: 0,
                                ..
                            }
                        }
                    ));
                    assert_eq!(
                        m.memory.read::<8>(GuestAddr(OBJECT + 432), 8).unwrap(),
                        [0xa5; 8]
                    );
                }
            }
        }
    }

    #[test]
    fn activation_is_explicit_and_default_missing_provider_never_completes_query() {
        let (mut m, mut k) = fixture();
        let registers = m.ctx.gpr;
        assert!(k.native_title_users_snapshot().is_none());
        assert!(k.call(&mut m, SIGNIN).is_err());
        assert_eq!(m.ctx.gpr, registers);
        assert!(!k.calls.last().unwrap().completed);
        assert!(k.calls.last().unwrap().outputs.is_empty());
        assert!(k.bind_native_local_profile(0, key("local-a")).is_err());
        k.enable_native_title_users().unwrap();
        let before = k.native_title_users_snapshot();
        assert!(k.enable_native_title_users().is_err());
        assert_eq!(k.native_title_users_snapshot(), before);
    }

    #[test]
    fn native_profile_binding_is_owned_and_does_not_fabricate_guest_signin_or_xuid() {
        let (mut m, mut k) = fixture();
        k.enable_native_title_users().unwrap();
        let notifications = k.native_notifications_snapshot();
        k.bind_native_local_profile(0, key("existing-pc-profile-a"))
            .unwrap();
        let bound = k.native_title_users_snapshot().unwrap();
        assert_eq!(bound.generation, 1);
        assert_eq!(
            bound.slots[0].as_ref().unwrap().as_str(),
            "existing-pc-profile-a"
        );
        for ordinal in [528, 522] {
            query(&mut m, ordinal, 0);
            let registers = m.ctx.gpr;
            assert!(
                k.call(&mut m, if ordinal == 528 { SIGNIN } else { XUID })
                    .is_err()
            );
            assert_eq!(m.ctx.gpr, registers);
            assert_eq!(k.native_title_users_snapshot(), Some(bound.clone()));
            assert!(k.calls.last().unwrap().outputs.is_empty());
            assert!(!k.calls.last().unwrap().completed);
        }
        let returned = k.unbind_native_local_profile(0).unwrap();
        assert_eq!(returned.as_str(), "existing-pc-profile-a");
        query(&mut m, 528, 0);
        k.call(&mut m, SIGNIN).unwrap();
        let state = k.native_title_users_snapshot().unwrap();
        assert_eq!(state.generation, 2);
        assert_eq!(state.successful_queries, 1);
        assert_eq!(k.native_notifications_snapshot(), notifications);
    }

    #[test]
    fn profile_slots_reject_duplicate_bindings_bad_keys_and_exhaustion_transactionally() {
        for value in [
            "",
            "../profile",
            "profile name",
            "profile@example",
            "\n",
            "é",
        ] {
            assert!(NativePcProfileKey::new(value.into()).is_err());
        }
        assert!(NativePcProfileKey::new("a".repeat(129)).is_err());
        let (_, mut k) = crate::tests::fixture();
        let (_, mut other) = crate::tests::fixture();
        k.enable_native_title_users().unwrap();
        other.enable_native_title_users().unwrap();
        assert_ne!(
            k.native_title_users_snapshot().unwrap().registry_id,
            other.native_title_users_snapshot().unwrap().registry_id
        );
        k.bind_native_local_profile(1, key("existing-a")).unwrap();
        let before = k.native_title_users_snapshot();
        for (slot, profile) in [
            (1, "existing-b"),
            (2, "existing-a"),
            (4, "existing-c"),
            (u32::MAX, "existing-d"),
        ] {
            assert!(k.bind_native_local_profile(slot, key(profile)).is_err());
            assert_eq!(k.native_title_users_snapshot(), before);
        }
        assert!(k.unbind_native_local_profile(0).is_err());
        assert!(k.unbind_native_local_profile(4).is_err());
        assert_eq!(k.native_title_users_snapshot(), before);
        assert!(
            other
                .native_title_users_snapshot()
                .unwrap()
                .slots
                .iter()
                .all(Option::is_none)
        );
        k.title_users.as_mut().unwrap().generation = u64::MAX;
        let exhausted = k.native_title_users_snapshot();
        assert!(k.bind_native_local_profile(2, key("existing-b")).is_err());
        assert!(k.unbind_native_local_profile(1).is_err());
        assert_eq!(k.native_title_users_snapshot(), exhausted);
    }

    #[test]
    fn invalid_caller_owned_stack_registers_or_object_never_observe_registry() {
        for ordinal in [528, 522] {
            for case in 0..25 {
                let (mut m, mut k) = fixture();
                k.enable_native_title_users().unwrap();
                query(&mut m, ordinal, 0);
                match case {
                    0 => m.invalidate_gpr(3, 0x1234),
                    1 => m.ctx.gpr[3] |= 1 << 40,
                    2 => m.ctx.gpr[3] = 4,
                    3 => m.invalidate_gpr(13, 0x1234),
                    4 => m.ctx.gpr[13] = 0x6200,
                    5 => m.exclusive_single_thread = false,
                    6 => m.ctx.lr += 4,
                    7 => m.last_pc = Some(0x823c_eb44),
                    8 => m.invalidate_gpr(1, 0x1234),
                    9 => m.ctx.gpr[1] += 4,
                    10 => k.virtual_memory = Default::default(),
                    11 => m
                        .memory
                        .store_u32(GuestAddr(CONSTRUCTOR_STACK), CONSTRUCTOR_STACK + 112)
                        .unwrap(),
                    12 => m
                        .memory
                        .store_u32(GuestAddr(CONSTRUCTOR_STACK + 120), 0)
                        .unwrap(),
                    13 => m.invalidate_gpr(31, 0x1234),
                    14 => m.ctx.gpr[31] = 0xffff_fff0,
                    15 => m.memory.store_u32(GuestAddr(OBJECT), 0).unwrap(),
                    16 => m.memory.store_u32(GuestAddr(OBJECT + 4), 0).unwrap(),
                    17 => m
                        .memory
                        .store_u32(GuestAddr(COMPANION + 112), OBJECT + 4)
                        .unwrap(),
                    18 => m.memory.store_u32(GuestAddr(COMPANION + 304), 1).unwrap(),
                    19 => m.memory.store_u32(GuestAddr(0x82df_2ed4), 0).unwrap(),
                    20 => m
                        .memory
                        .store_u32(GuestAddr(OBJECT + 424), 0x6000_1234)
                        .unwrap(),
                    21 => m.invalidate_gpr(29, 0x1234),
                    22 => m.invalidate_gpr(28, 0x1234),
                    23 => m
                        .memory
                        .store_u32(
                            GuestAddr(if ordinal == 528 {
                                0x823c_eb40
                            } else {
                                0x82c6_fedc
                            }),
                            0,
                        )
                        .unwrap(),
                    _ => m
                        .memory
                        .store_u32(
                            GuestAddr(if ordinal == 528 {
                                0x828d_ce18
                            } else {
                                0x828d_ce2c
                            }),
                            0,
                        )
                        .unwrap(),
                }
                let before = k.native_title_users_snapshot();
                let registers = m.ctx.gpr;
                let memory: Vec<_> = m.memory.regions().map(|(a, b)| (a, b.to_vec())).collect();
                assert!(
                    k.call(&mut m, if ordinal == 528 { SIGNIN } else { XUID })
                        .is_err(),
                    "ordinal{ordinal}case{case}"
                );
                assert_eq!(k.native_title_users_snapshot(), before);
                assert_eq!(m.ctx.gpr, registers);
                assert_eq!(
                    m.memory
                        .regions()
                        .map(|(a, b)| (a, b.to_vec()))
                        .collect::<Vec<_>>(),
                    memory
                );
                assert!(!k.calls.last().unwrap().completed);
                assert!(k.calls.last().unwrap().outputs.is_empty());
            }
        }
    }

    #[test]
    fn identity_query_rejects_bad_span_mask_wrapper_and_observation_overflow_without_writes() {
        for case in 0..8 {
            let (mut m, mut k) = fixture();
            k.enable_native_title_users().unwrap();
            query(&mut m, 522, 0);
            match case {
                0 => m.ctx.gpr[4] = 3,
                1 => m.ctx.gpr[4] |= 1 << 40,
                2 => m.invalidate_gpr(5, 0x1234),
                3 => m.ctx.gpr[5] += 8,
                4 => m.ctx.gpr[5] = 0xffff_fff8,
                5 => m.memory.store_u32(GuestAddr(STACK + 88), 0).unwrap(),
                6 => m
                    .memory
                    .store_u32(GuestAddr(STACK), CONSTRUCTOR_STACK + 16)
                    .unwrap(),
                _ => k.title_users.as_mut().unwrap().queries = u64::MAX,
            }
            let before = k.native_title_users_snapshot();
            let old_xuid = m.memory.read::<8>(GuestAddr(OBJECT + 432), 8).unwrap();
            let registers = m.ctx.gpr;
            assert!(k.call(&mut m, XUID).is_err(), "case{case}");
            assert_eq!(m.ctx.gpr, registers);
            assert_eq!(k.native_title_users_snapshot(), before);
            assert_eq!(
                m.memory.read::<8>(GuestAddr(OBJECT + 432), 8).unwrap(),
                old_xuid
            );
            assert!(k.calls.last().unwrap().outputs.is_empty());
        }
    }
}
