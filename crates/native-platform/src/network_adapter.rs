//! Bounded read-only observation of one unambiguous native IPv4 LAN adapter.
//! Configuration is not evidence of Internet connectivity or an online session.

use std::io;

/// Owned values copied from one Windows GetAdaptersAddresses observation.
/// IPv4 octets are in network order. Interface indices/LUIDs identify this
/// observation; they are not promised persistent across interface changes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveIpv4Adapter {
    pub adapter_name: String,
    pub friendly_name: String,
    pub interface_index: u32,
    pub interface_luid: u64,
    pub interface_type: u32,
    pub adapter_flags: u32,
    pub ipv4: [u8; 4],
    pub prefix_length: u8,
    pub mac: [u8; 6],
    pub prefix_origin: i32,
    pub suffix_origin: i32,
    pub dad_state: i32,
    pub valid_lifetime: u32,
    pub preferred_lifetime: u32,
    pub lease_lifetime: u32,
    pub ipv4_gateways: Vec<[u8; 4]>,
    pub ipv4_dns_servers: Vec<[u8; 4]>,
    /// IPv6 configuration is observed but outside this IPv4 result profile.
    pub unrepresented_ipv6_gateway_count: usize,
    pub unrepresented_ipv6_dns_server_count: usize,
}

/// Select exactly one up Ethernet/WLAN interface with exactly one preferred,
/// nontransient usable IPv4 address and a six-byte unicast MAC. Manual/manual
/// origins qualify; DHCP/DHCP also requires the adapter's actual DHCP flag.
/// Multiple eligible interfaces or addresses are errors, never first-match
/// routing choices. The interface type does not establish physical hardware.
pub fn active_ipv4_adapter() -> io::Result<ActiveIpv4Adapter> {
    #[cfg(windows)]
    {
        windows::active_ipv4_adapter()
    }
    #[cfg(not(windows))]
    {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "native IPv4 adapter observation is implemented only on Windows",
        ))
    }
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::{collections::BTreeSet, mem, net::Ipv4Addr};
    use windows_sys::Win32::{
        Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_SUCCESS},
        NetworkManagement::{
            IpHelper::{
                GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_MULTICAST,
                GetAdaptersAddresses, IF_TYPE_ETHERNET_CSMACD, IF_TYPE_IEEE80211,
                IP_ADAPTER_ADDRESS_TRANSIENT, IP_ADAPTER_ADDRESSES_LH, IP_ADAPTER_DHCP_ENABLED,
                IP_ADAPTER_DNS_SERVER_ADDRESS_XP, IP_ADAPTER_GATEWAY_ADDRESS_LH,
                IP_ADAPTER_UNICAST_ADDRESS_LH,
            },
            Ndis::IfOperStatusUp,
        },
        Networking::WinSock::{
            AF_INET, AF_INET6, IpDadStatePreferred, IpPrefixOriginDhcp, IpPrefixOriginManual,
            IpSuffixOriginDhcp, IpSuffixOriginManual, SOCKADDR, SOCKADDR_IN, SOCKADDR_IN6,
            SOCKET_ADDRESS,
        },
    };

    const INITIAL_BUFFER_BYTES: usize = 15 * 1024;
    const MAX_BUFFER_BYTES: usize = 1024 * 1024;
    const MAX_ADAPTERS: usize = 128;
    const MAX_LIST_NODES: usize = 256;
    const MAX_NAME_UNITS: usize = 4096;

    // Every returned native record used here is at most eight-byte aligned.
    const _: () = assert!(mem::align_of::<IP_ADAPTER_ADDRESSES_LH>() <= mem::align_of::<u64>());
    const _: () =
        assert!(mem::align_of::<IP_ADAPTER_UNICAST_ADDRESS_LH>() <= mem::align_of::<u64>());
    const _: () =
        assert!(mem::align_of::<IP_ADAPTER_GATEWAY_ADDRESS_LH>() <= mem::align_of::<u64>());
    const _: () =
        assert!(mem::align_of::<IP_ADAPTER_DNS_SERVER_ADDRESS_XP>() <= mem::align_of::<u64>());

    fn invalid(message: &str) -> io::Error {
        io::Error::new(io::ErrorKind::InvalidData, message)
    }

    struct AddressBuffer {
        words: Vec<u64>,
        bytes: usize,
    }

    impl AddressBuffer {
        fn new(bytes: usize) -> io::Result<Self> {
            if !(mem::size_of::<IP_ADAPTER_ADDRESSES_LH>()..=MAX_BUFFER_BYTES).contains(&bytes) {
                return Err(invalid(
                    "GetAdaptersAddresses buffer size is outside the native bound",
                ));
            }
            let count = bytes.div_ceil(mem::size_of::<u64>());
            let mut words = Vec::new();
            words.try_reserve_exact(count).map_err(io::Error::other)?;
            words.resize(count, 0);
            Ok(Self { words, bytes })
        }

        fn pointer(&mut self) -> *mut IP_ADAPTER_ADDRESSES_LH {
            self.words.as_mut_ptr().cast()
        }

        fn range(&self, pointer: usize, bytes: usize, alignment: usize) -> io::Result<()> {
            let base = self.words.as_ptr() as usize;
            let end = base
                .checked_add(self.bytes)
                .ok_or_else(|| invalid("native buffer overflow"))?;
            if pointer < base
                || !pointer.is_multiple_of(alignment)
                || pointer.checked_add(bytes).is_none_or(|limit| limit > end)
            {
                return Err(invalid(
                    "native adapter pointer is misaligned or outside its owned buffer",
                ));
            }
            Ok(())
        }

        // Only the C POD integer/pointer records imported above and primitive
        // integers are read. The backing bytes are initialized, and every copy
        // is checked for range/alignment before a native pointer is dereferenced.
        fn read<T: Copy>(&self, pointer: *const T) -> io::Result<T> {
            self.range(pointer as usize, mem::size_of::<T>(), mem::align_of::<T>())?;
            // SAFETY: the owned initialized buffer contains the native POD
            // record at this checked aligned address for this complete copy.
            Ok(unsafe { pointer.read() })
        }

        fn node<T: Copy>(&self, pointer: *const T) -> io::Result<T> {
            let length = self.read(pointer.cast::<u32>())? as usize;
            if length < mem::size_of::<T>() {
                return Err(invalid("native adapter record version is too short"));
            }
            self.range(pointer as usize, length, mem::align_of::<T>())?;
            self.read(pointer)
        }

        fn ansi_name(&self, pointer: *const u8) -> io::Result<String> {
            let mut bytes = Vec::new();
            for index in 0..MAX_NAME_UNITS {
                let address = (pointer as usize)
                    .checked_add(index)
                    .ok_or_else(|| invalid("adapter name overflow"))?;
                let value = self.read(address as *const u8)?;
                if value == 0 {
                    if bytes.is_empty() {
                        return Err(invalid("native adapter name is empty"));
                    }
                    return String::from_utf8(bytes)
                        .map_err(|_| invalid("native adapter name is not UTF-8"));
                }
                bytes.push(value);
            }
            Err(invalid("native adapter name exceeds its bound"))
        }

        fn wide_name(&self, pointer: *const u16) -> io::Result<String> {
            let mut units = Vec::new();
            for index in 0..MAX_NAME_UNITS {
                let address = (pointer as usize)
                    .checked_add(index * mem::size_of::<u16>())
                    .ok_or_else(|| invalid("adapter friendly name overflow"))?;
                let value = self.read(address as *const u16)?;
                if value == 0 {
                    if units.is_empty() {
                        return Err(invalid("native adapter friendly name is empty"));
                    }
                    return String::from_utf16(&units)
                        .map_err(|_| invalid("native adapter friendly name is invalid UTF-16"));
                }
                units.push(value);
            }
            Err(invalid("native adapter friendly name exceeds its bound"))
        }

        fn socket_ipv4(&self, address: &SOCKET_ADDRESS) -> io::Result<Option<[u8; 4]>> {
            let length = usize::try_from(address.iSockaddrLength)
                .map_err(|_| invalid("negative native socket address length"))?;
            if length < mem::size_of::<SOCKADDR>() {
                return Err(invalid("native socket address is truncated"));
            }
            self.range(
                address.lpSockaddr as usize,
                length,
                mem::align_of::<SOCKADDR>(),
            )?;
            let family = self.read(address.lpSockaddr)?.sa_family;
            match family {
                AF_INET => {
                    if length < mem::size_of::<SOCKADDR_IN>() {
                        return Err(invalid("native IPv4 address is truncated"));
                    }
                    let value = self.read(address.lpSockaddr.cast::<SOCKADDR_IN>())?;
                    // SAFETY: IPv4 IN_ADDR's byte view has the same initialized
                    // four network-order octets, without host integer swapping.
                    let octets = unsafe { value.sin_addr.S_un.S_un_b };
                    Ok(Some([octets.s_b1, octets.s_b2, octets.s_b3, octets.s_b4]))
                }
                AF_INET6 => {
                    if length < mem::size_of::<SOCKADDR_IN6>() {
                        return Err(invalid("native IPv6 configuration is truncated"));
                    }
                    self.read(address.lpSockaddr.cast::<SOCKADDR_IN6>())?;
                    Ok(None)
                }
                _ => Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "native adapter configuration has an unsupported address family",
                )),
            }
        }
    }

    fn visit(seen: &mut BTreeSet<usize>, pointer: usize, limit: usize) -> io::Result<()> {
        if seen.len() >= limit || !seen.insert(pointer) {
            return Err(invalid(
                "native adapter linked list is cyclic or exceeds its bound",
            ));
        }
        Ok(())
    }

    fn usable_local_ipv4(address: [u8; 4], prefix_length: u8) -> bool {
        let ip = Ipv4Addr::from(address);
        if address[0] == 0
            || address[0] >= 224
            || ip.is_loopback()
            || ip.is_link_local()
            || ip.is_broadcast()
            || !(1..=32).contains(&prefix_length)
        {
            return false;
        }
        if prefix_length <= 30 {
            let mask = u32::MAX >> prefix_length;
            let host = u32::from_be_bytes(address) & mask;
            if host == 0 || host == mask {
                return false;
            }
        }
        true
    }

    fn supported_origin(prefix: i32, suffix: i32, adapter_flags: u32) -> bool {
        (prefix == IpPrefixOriginManual && suffix == IpSuffixOriginManual)
            || (prefix == IpPrefixOriginDhcp
                && suffix == IpSuffixOriginDhcp
                && adapter_flags & IP_ADAPTER_DHCP_ENABLED != 0)
    }

    fn unicast(
        buffer: &AddressBuffer,
        first: *const IP_ADAPTER_UNICAST_ADDRESS_LH,
        adapter_flags: u32,
    ) -> io::Result<Option<(IP_ADAPTER_UNICAST_ADDRESS_LH, [u8; 4])>> {
        let mut pointer = first;
        let mut seen = BTreeSet::new();
        let mut selected = None;
        while !pointer.is_null() {
            visit(&mut seen, pointer as usize, MAX_LIST_NODES)?;
            let value = buffer.node(pointer)?;
            pointer = value.Next;
            // SAFETY: these union views contain the documented raw u32 fields.
            let flags = unsafe { value.Anonymous.Anonymous.Flags };
            if value.DadState != IpDadStatePreferred
                || flags & IP_ADAPTER_ADDRESS_TRANSIENT != 0
                || value.ValidLifetime == 0
                || value.PreferredLifetime == 0
            {
                continue;
            }
            let Some(address) = buffer.socket_ipv4(&value.Address)? else {
                continue;
            };
            if !usable_local_ipv4(address, value.OnLinkPrefixLength) {
                continue;
            }
            if !supported_origin(value.PrefixOrigin, value.SuffixOrigin, adapter_flags) {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "preferred native IPv4 address has unsupported assignment origins",
                ));
            }
            if selected.replace((value, address)).is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "native adapter has multiple qualifying preferred IPv4 addresses",
                ));
            }
        }
        Ok(selected)
    }

    fn gateways(
        buffer: &AddressBuffer,
        first: *const IP_ADAPTER_GATEWAY_ADDRESS_LH,
    ) -> io::Result<(Vec<[u8; 4]>, usize)> {
        let mut pointer = first;
        let mut seen = BTreeSet::new();
        let mut ipv4 = Vec::new();
        let mut ipv6 = 0;
        while !pointer.is_null() {
            visit(&mut seen, pointer as usize, MAX_LIST_NODES)?;
            let value = buffer.node(pointer)?;
            pointer = value.Next;
            match buffer.socket_ipv4(&value.Address)? {
                Some(address) => ipv4.push(address),
                None => ipv6 += 1,
            }
        }
        Ok((ipv4, ipv6))
    }

    fn dns_servers(
        buffer: &AddressBuffer,
        first: *const IP_ADAPTER_DNS_SERVER_ADDRESS_XP,
    ) -> io::Result<(Vec<[u8; 4]>, usize)> {
        let mut pointer = first;
        let mut seen = BTreeSet::new();
        let mut ipv4 = Vec::new();
        let mut ipv6 = 0;
        while !pointer.is_null() {
            visit(&mut seen, pointer as usize, MAX_LIST_NODES)?;
            let value = buffer.node(pointer)?;
            pointer = value.Next;
            match buffer.socket_ipv4(&value.Address)? {
                Some(address) => ipv4.push(address),
                None => ipv6 += 1,
            }
        }
        Ok((ipv4, ipv6))
    }

    fn select(buffer: &AddressBuffer) -> io::Result<ActiveIpv4Adapter> {
        let mut pointer = buffer.words.as_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        let mut seen = BTreeSet::new();
        let mut selected = None;
        while !pointer.is_null() {
            visit(&mut seen, pointer as usize, MAX_ADAPTERS)?;
            let adapter = buffer.node(pointer)?;
            pointer = adapter.Next;
            if adapter.OperStatus != IfOperStatusUp
                || !matches!(adapter.IfType, IF_TYPE_ETHERNET_CSMACD | IF_TYPE_IEEE80211)
                || adapter.PhysicalAddressLength != 6
            {
                continue;
            }
            let mac: [u8; 6] = adapter.PhysicalAddress[..6]
                .try_into()
                .expect("six-byte slice");
            if mac == [0; 6] || mac[0] & 1 != 0 {
                continue;
            }
            // SAFETY: each union's documented integer view is initialized by
            // Windows; no indirect memory or guessed identifier is consumed.
            let flags = unsafe { adapter.Anonymous2.Flags };
            let Some((address, ipv4)) = unicast(buffer, adapter.FirstUnicastAddress, flags)? else {
                continue;
            };
            let interface_index = unsafe { adapter.Anonymous1.Anonymous.IfIndex };
            let interface_luid = unsafe { adapter.Luid.Value };
            if interface_index == 0 || interface_luid == 0 {
                return Err(invalid("native IPv4 adapter identity is missing"));
            }
            let (ipv4_gateways, unrepresented_ipv6_gateway_count) =
                gateways(buffer, adapter.FirstGatewayAddress)?;
            let (ipv4_dns_servers, unrepresented_ipv6_dns_server_count) =
                dns_servers(buffer, adapter.FirstDnsServerAddress)?;
            let observation = ActiveIpv4Adapter {
                adapter_name: buffer.ansi_name(adapter.AdapterName)?,
                friendly_name: buffer.wide_name(adapter.FriendlyName)?,
                interface_index,
                interface_luid,
                interface_type: adapter.IfType,
                adapter_flags: flags,
                ipv4,
                prefix_length: address.OnLinkPrefixLength,
                mac,
                prefix_origin: address.PrefixOrigin,
                suffix_origin: address.SuffixOrigin,
                dad_state: address.DadState,
                valid_lifetime: address.ValidLifetime,
                preferred_lifetime: address.PreferredLifetime,
                lease_lifetime: address.LeaseLifetime,
                ipv4_gateways,
                ipv4_dns_servers,
                unrepresented_ipv6_gateway_count,
                unrepresented_ipv6_dns_server_count,
            };
            if selected.replace(observation).is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "multiple native adapters satisfy the IPv4 profile",
                ));
            }
        }
        selected.ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "no native adapter satisfies the IPv4 profile",
            )
        })
    }

    pub(super) fn active_ipv4_adapter() -> io::Result<ActiveIpv4Adapter> {
        let mut capacity = INITIAL_BUFFER_BYTES;
        for attempt in 0..2 {
            let mut buffer = AddressBuffer::new(capacity)?;
            let mut bytes = u32::try_from(capacity).expect("bounded native buffer fits ULONG");
            // SAFETY: this fresh owned zero-initialized allocation has at least
            // the supplied capacity and correct native alignment. All returned
            // pointers remain inside it and are validated before parsing. This
            // synchronous call only queries local interface configuration.
            let result = unsafe {
                GetAdaptersAddresses(
                    u32::from(AF_INET),
                    GAA_FLAG_INCLUDE_GATEWAYS | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST,
                    std::ptr::null(),
                    buffer.pointer(),
                    &mut bytes,
                )
            };
            if result == ERROR_BUFFER_OVERFLOW && attempt == 0 {
                let required = bytes as usize;
                if required <= capacity || required > MAX_BUFFER_BYTES {
                    return Err(invalid(
                        "native adapter resize request is inconsistent or exceeds its bound",
                    ));
                }
                capacity = required;
                continue;
            }
            if result != ERROR_SUCCESS {
                return Err(io::Error::from_raw_os_error(result as i32));
            }
            if bytes as usize > capacity
                || (bytes as usize) < mem::size_of::<IP_ADAPTER_ADDRESSES_LH>()
            {
                return Err(invalid("native adapter result size is inconsistent"));
            }
            buffer.bytes = bytes as usize;
            return select(&buffer);
        }
        unreachable!("bounded adapter query returns on its second attempt")
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn native_pointer_parser_rejects_foreign_misaligned_short_and_cyclic_nodes() {
            let mut buffer = AddressBuffer::new(INITIAL_BUFFER_BYTES).unwrap();
            let pointer = buffer.pointer();
            assert!(
                buffer
                    .node::<IP_ADAPTER_ADDRESSES_LH>(std::ptr::null())
                    .is_err()
            );
            assert!(
                buffer
                    .read::<u64>((pointer as usize + 1) as *const u64)
                    .is_err()
            );
            assert!(buffer.node(pointer).is_err());
            let mut adapter = IP_ADAPTER_ADDRESSES_LH::default();
            // Assign the documented integer union view without reading it.
            adapter.Anonymous1.Anonymous.Length = mem::size_of::<IP_ADAPTER_ADDRESSES_LH>() as u32;
            adapter.Next = pointer;
            // SAFETY: the fixture writes one native POD record into its aligned
            // owned buffer; the intentional cycle is checked before reuse.
            unsafe { pointer.write(adapter) };
            assert!(select(&buffer).is_err());
            let end = buffer.words.as_ptr() as usize + buffer.bytes;
            assert!(buffer.range(end - 4, 8, 4).is_err());
        }

        #[test]
        fn ipv4_profile_rejects_unusable_addresses_and_requires_actual_origin_evidence() {
            for address in [
                [0, 1, 2, 3],
                [127, 0, 0, 1],
                [169, 254, 3, 4],
                [224, 1, 2, 3],
                [255; 4],
                [192, 168, 1, 0],
                [192, 168, 1, 255],
            ] {
                assert!(!usable_local_ipv4(address, 24));
            }
            assert!(usable_local_ipv4([192, 168, 1, 2], 24));
            assert!(usable_local_ipv4([192, 0, 2, 0], 31));
            assert!(!usable_local_ipv4([192, 168, 1, 2], 0));
            assert!(supported_origin(
                IpPrefixOriginManual,
                IpSuffixOriginManual,
                IP_ADAPTER_DHCP_ENABLED
            ));
            assert!(supported_origin(
                IpPrefixOriginDhcp,
                IpSuffixOriginDhcp,
                IP_ADAPTER_DHCP_ENABLED
            ));
            assert!(!supported_origin(IpPrefixOriginDhcp, IpSuffixOriginDhcp, 0));
            assert!(!supported_origin(
                IpPrefixOriginDhcp,
                IpSuffixOriginManual,
                IP_ADAPTER_DHCP_ENABLED
            ));

            let mut buffer = AddressBuffer::new(INITIAL_BUFFER_BYTES).unwrap();
            let pointer = buffer.words.as_mut_ptr().cast::<SOCKADDR_IN>();
            let mut address = SOCKADDR_IN::default();
            address.sin_family = AF_INET;
            address.sin_addr.S_un.S_addr = u32::from_ne_bytes([10, 20, 30, 40]);
            // SAFETY: this writes a fully initialized native POD socket fixture
            // to aligned owned storage, never to an OS or title address.
            unsafe { pointer.write(address) };
            let socket = SOCKET_ADDRESS {
                lpSockaddr: pointer.cast(),
                iSockaddrLength: mem::size_of::<SOCKADDR_IN>() as i32,
            };
            assert_eq!(buffer.socket_ipv4(&socket).unwrap(), Some([10, 20, 30, 40]));
            let short = SOCKET_ADDRESS {
                iSockaddrLength: 2,
                ..socket
            };
            assert!(buffer.socket_ipv4(&short).is_err());
        }

        #[test]
        #[ignore = "requires one unambiguous active Windows IPv4 LAN adapter; run explicitly for host evidence"]
        fn observes_actual_unique_active_ipv4_adapter() {
            let actual = active_ipv4_adapter().unwrap();
            println!("actual native IPv4 adapter: {actual:?}");
            assert!(!actual.adapter_name.is_empty());
            assert!(!actual.friendly_name.is_empty());
            assert!(usable_local_ipv4(actual.ipv4, actual.prefix_length));
        }
    }
}
