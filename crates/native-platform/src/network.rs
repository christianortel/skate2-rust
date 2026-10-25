//! Owned Windows Winsock initialization. This opens no socket or connection.
//!
//! Each successful WSAStartup owns exactly one WSACleanup obligation. Only
//! negotiated scalar versions cross this boundary; host WSADATA pointers and
//! architecture-dependent layout never escape.
//! <https://learn.microsoft.com/en-us/windows/win32/api/winsock/nf-winsock-wsastartup>
//! <https://learn.microsoft.com/en-us/windows/win32/api/winsock/nf-winsock-wsacleanup>

use std::io;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WinsockInformation {
    pub version: u16,
    pub highest_version: u16,
}

/// A non-cloneable, process-wide native startup reference. The owner must keep
/// it alive until all operations using it have stopped and their workers joined.
#[derive(Debug)]
pub struct WinsockLease {
    information: WinsockInformation,
    active: bool,
}

impl WinsockLease {
    pub fn startup(version: u16) -> io::Result<Self> {
        let information = platform::startup(version)?;
        Ok(Self {
            information,
            active: true,
        })
    }

    pub fn information(&self) -> WinsockInformation {
        self.information
    }

    /// Attempt the single owned cleanup explicitly, allowing the caller to
    /// observe a genuine cleanup error. Drop does not retry a failed attempt.
    pub fn close(mut self) -> io::Result<()> {
        self.active = false;
        platform::cleanup()
    }
}

impl Drop for WinsockLease {
    fn drop(&mut self) {
        if self.active {
            self.active = false;
            // Drop cannot report OS teardown failures. Call close explicitly
            // when a cleanup result is required by the owning application.
            let _ = platform::cleanup();
        }
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use windows_sys::Win32::Networking::WinSock::{
        WSACleanup, WSADATA, WSAGetLastError, WSAStartup,
    };

    pub(super) fn startup(version: u16) -> io::Result<WinsockInformation> {
        let mut data = WSADATA::default();
        // SAFETY: WSADATA is the Windows binding's actual host layout and is
        // aligned, initialized, writable and alive for the call. No title
        // pointer is supplied. WSAStartup returns its error directly.
        let status = unsafe { WSAStartup(version, &mut data) };
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status));
        }
        Ok(WinsockInformation {
            version: data.wVersion,
            highest_version: data.wHighVersion,
        })
    }

    pub(super) fn cleanup() -> io::Result<()> {
        // SAFETY: only the non-cloneable startup owner invokes cleanup, once
        // per successful WSAStartup; it transfers no pointers or handles.
        if unsafe { WSACleanup() } != 0 {
            // SAFETY: capture the error on the same native thread immediately
            // after WSACleanup, before another Winsock operation can alter it.
            return Err(io::Error::from_raw_os_error(unsafe { WSAGetLastError() }));
        }
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn probe_unbound_socket() -> io::Result<()> {
        use windows_sys::Win32::Networking::WinSock::{
            AF_INET, INVALID_SOCKET, IPPROTO_UDP, SOCK_DGRAM, closesocket, socket,
        };
        // SAFETY: this creates only an unbound datagram socket. It sends no
        // packets and transfers no external address or borrowed pointer.
        let handle = unsafe { socket(i32::from(AF_INET), SOCK_DGRAM, IPPROTO_UDP) };
        if handle == INVALID_SOCKET {
            return Err(io::Error::from_raw_os_error(unsafe { WSAGetLastError() }));
        }
        // SAFETY: socket just returned this uniquely owned live handle.
        if unsafe { closesocket(handle) } != 0 {
            return Err(io::Error::from_raw_os_error(unsafe { WSAGetLastError() }));
        }
        Ok(())
    }
}

#[cfg(not(windows))]
mod platform {
    use super::*;
    pub(super) fn startup(_: u16) -> io::Result<WinsockInformation> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "the launch network provider requires native Windows Winsock",
        ))
    }
    pub(super) fn cleanup() -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "Windows only"))
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn independent_native_references_survive_a_peer_cleanup_without_traffic() {
        let first = WinsockLease::startup(0x0202).unwrap();
        let second = WinsockLease::startup(0x0202).unwrap();
        assert_eq!(first.information().version, 0x0202);
        assert!(first.information().highest_version >= 0x0202);
        first.close().unwrap();
        platform::probe_unbound_socket().unwrap();
        second.close().unwrap();
    }

    #[test]
    fn unsupported_native_version_returns_the_real_startup_error() {
        let error = WinsockLease::startup(0).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(10092)); // WSAVERNOTSUPPORTED
        // A failed startup acquired no cleanup obligation and does not poison
        // a subsequent actual supported initialization.
        WinsockLease::startup(0x0202).unwrap().close().unwrap();
    }
}
