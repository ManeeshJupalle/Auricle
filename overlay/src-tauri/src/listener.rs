//! Whose program is on the engine's port. A loopback port is anyone's to
//! take, so on a shared PC another signed-in user's engine, or a program
//! posing as one, can hold it first. Without this check the overlay would send
//! it this user's questions and paste its answers as their dictation.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// Refuses the engine URL while something this Windows user isn't running
/// listens there. Asked before each request, as the port can change hands at
/// any time, and that still leaves the moment between the two. An engine on
/// another machine has no process here to look at. With nothing listening the
/// request fails by itself.
pub fn check(base_url: &str) -> Result<(), String> {
    let Some((ips, port)) = loopback(base_url) else {
        return Ok(());
    };
    if ips.into_iter().all(|ip| os::ours(ip, port)) {
        Ok(())
    } else {
        Err(refusal(base_url))
    }
}

pub fn refusal(base_url: &str) -> String {
    format!(
        "Another account's program holds {base_url}, so Auricle won't use it. If another Windows \
         user has Auricle open, they need to sign out, or choose Quit overlay in the tray and then \
         End task on auricle.exe in Task Manager's Details tab."
    )
}

/// The addresses and port to look at, when `base_url` is on this machine.
fn loopback(base_url: &str) -> Option<(Vec<IpAddr>, u16)> {
    let url = tauri::Url::parse(base_url).ok()?;
    let port = url.port_or_known_default()?;
    let host = url.host_str()?.trim_end_matches('.');
    if host == "localhost" || host.ends_with(".localhost") {
        // A client may try either.
        let both = [Ipv4Addr::LOCALHOST.into(), Ipv6Addr::LOCALHOST.into()];
        return Some((both.to_vec(), port));
    }
    let ip: IpAddr = host.trim_matches(['[', ']']).parse().ok()?;
    let ip = ip.to_canonical();
    ip.is_loopback().then(|| (vec![ip], port))
}

/// Which of `listeners` a connection to `ip` reaches: the ones on that very
/// address, or else the ones on every address. An IPv6 one of those can take
/// IPv4 connections too.
#[cfg_attr(not(windows), allow(dead_code))]
fn reached(listeners: &[(IpAddr, u32)], ip: IpAddr) -> Vec<u32> {
    let exact = listeners.iter().any(|(at, _)| *at == ip);
    let everywhere = |at: &IpAddr| at.is_unspecified() && (at.is_ipv6() || ip.is_ipv4());
    listeners
        .iter()
        .filter(|(at, _)| if exact { *at == ip } else { everywhere(at) })
        .map(|(_, pid)| *pid)
        .collect()
}

#[cfg(windows)]
mod os {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

    use windows::Win32::Foundation::{CloseHandle, ERROR_INSUFFICIENT_BUFFER, HANDLE};
    use windows::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID,
        TCP_TABLE_OWNER_PID_LISTENER,
    };
    use windows::Win32::Networking::WinSock::{AF_INET, AF_INET6};
    use windows::Win32::Security::{
        GetLengthSid, GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER,
    };
    use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    use windows::Win32::System::Threading::{
        GetCurrentProcess, GetCurrentProcessId, OpenProcess, OpenProcessToken,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };

    /// Whether whatever listens at `ip`:`port` is this user's. True with
    /// nothing there; false if Windows won't say.
    pub fn ours(ip: IpAddr, port: u16) -> bool {
        listeners(port).is_some_and(|all| super::reached(&all, ip).into_iter().all(is_this_user))
    }

    /// Every listener on `port`: its address and its process.
    fn listeners(port: u16) -> Option<Vec<(IpAddr, u32)>> {
        // The port is in network order, in the low half of its field.
        let on_port = |raw: u32| u16::from_be(raw as u16) == port;
        let v4 = table::<MIB_TCPROW_OWNER_PID>(AF_INET.0)?
            .into_iter()
            .filter(|row| on_port(row.dwLocalPort))
            .map(|row| {
                let ip = Ipv4Addr::from(row.dwLocalAddr.to_ne_bytes());
                (ip.into(), row.dwOwningPid)
            });
        let v6 = table::<MIB_TCP6ROW_OWNER_PID>(AF_INET6.0)?
            .into_iter()
            .filter(|row| on_port(row.dwLocalPort))
            .map(|row| (Ipv6Addr::from(row.ucLocalAddr).into(), row.dwOwningPid));
        Some(v4.chain(v6).collect())
    }

    /// Windows' table of listening sockets. `Row` has to be the owner-pid row
    /// of `family`.
    fn table<Row: Copy>(family: u16) -> Option<Vec<Row>> {
        let mut bytes = 0u32;
        // The table can grow between being measured and being read.
        for _ in 0..5 {
            let mut buf = vec![0u32; bytes.div_ceil(4) as usize];
            // SAFETY: `buf` has room for the `bytes` it is said to have.
            let status = unsafe {
                GetExtendedTcpTable(
                    (bytes > 0).then_some(buf.as_mut_ptr().cast()),
                    &mut bytes,
                    false,
                    family.into(),
                    TCP_TABLE_OWNER_PID_LISTENER,
                    0,
                )
            };
            if status == ERROR_INSUFFICIENT_BUFFER.0 {
                continue;
            }
            if status != 0 {
                return None;
            }
            let count = *buf.first()? as usize;
            let rows = &buf[1..];
            let room = std::mem::size_of_val(rows) / std::mem::size_of::<Row>();
            // SAFETY: the rows follow the count, are made of u32s and bytes,
            // and are read only as far as the buffer goes.
            let rows = unsafe { std::slice::from_raw_parts(rows.as_ptr().cast(), count.min(room)) };
            return Some(rows.to_vec());
        }
        None
    }

    /// Windows lets a process open its user's others, but not another
    /// account's, so one it won't open is someone else's.
    fn is_this_user(pid: u32) -> bool {
        // SAFETY: query-only access, closed below.
        let Ok(process) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
        else {
            return false;
        };
        let theirs = user(process);
        // SAFETY: opened above.
        unsafe {
            let _ = CloseHandle(process);
        }
        match theirs {
            // SAFETY: a pseudo handle, which needs no closing.
            Some(theirs) => user(unsafe { GetCurrentProcess() }) == Some(theirs),
            // An engine this user runs as administrator opens, but keeps its
            // user to itself. Another account can't start one in this sign-in.
            // SAFETY: takes no arguments.
            None => {
                let here = sign_in(unsafe { GetCurrentProcessId() });
                here.is_some() && sign_in(pid) == here
            }
        }
    }

    /// The Windows session `pid` runs in, one per signed-in user.
    fn sign_in(pid: u32) -> Option<u32> {
        let mut session = 0;
        // SAFETY: writes to a local.
        unsafe { ProcessIdToSessionId(pid, &mut session) }.ok()?;
        Some(session)
    }

    /// The SID of the user `process` runs as.
    fn user(process: HANDLE) -> Option<Vec<u8>> {
        // SAFETY: the token is ours and closed here; the user is read from an
        // aligned local big enough for it and the longest SID.
        unsafe {
            let mut token = HANDLE::default();
            OpenProcessToken(process, TOKEN_QUERY, &mut token).ok()?;
            let mut buf = [0u64; 16];
            let mut len = 0u32;
            let read = GetTokenInformation(
                token,
                TokenUser,
                Some(buf.as_mut_ptr().cast()),
                std::mem::size_of_val(&buf) as u32,
                &mut len,
            );
            let _ = CloseHandle(token);
            read.ok()?;
            let sid = (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid;
            let bytes = std::slice::from_raw_parts(sid.0.cast::<u8>(), GetLengthSid(sid) as usize);
            Some(bytes.to_vec())
        }
    }
}

#[cfg(not(windows))]
mod os {
    pub fn ours(_ip: std::net::IpAddr, _port: u16) -> bool {
        true
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Windows' own RPC service, which runs under an account of its own and
    /// listens on every PC. Checking it sends it nothing.
    #[cfg(windows)]
    pub(crate) const NOT_OURS: &str = "http://127.0.0.1:135";

    #[test]
    fn a_program_of_this_user_may_hold_the_port() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        for host in ["127.0.0.1", "localhost", "[::ffff:127.0.0.1]"] {
            assert_eq!(check(&format!("http://{host}:{port}")), Ok(()), "{host}");
        }
        // On every address, as `auricle serve --bind 0.0.0.0:4820` does.
        let listener = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert_eq!(check(&format!("http://127.0.0.1:{port}")), Ok(()));
    }

    #[cfg(windows)]
    #[test]
    fn a_program_of_another_account_is_refused_with_what_to_do() {
        for url in [NOT_OURS, "http://localhost:135", "http://[::1]:135"] {
            let err = check(url).unwrap_err();
            assert!(err.starts_with("Another account's program holds"), "{err}");
            assert!(err.contains("sign out"), "{err}");
            // Quit alone leaves their engine on the port.
            assert!(err.contains("End task on auricle.exe"), "{err}");
        }
    }

    #[test]
    fn an_empty_port_is_left_to_fail_by_itself() {
        let gone = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", gone.local_addr().unwrap());
        drop(gone);
        assert_eq!(check(&url), Ok(()));
    }

    #[test]
    fn an_engine_on_another_machine_is_not_looked_up() {
        // Port 135 is taken here, which says nothing about those hosts.
        for url in [
            "http://192.168.1.20:135",
            "https://auricle.example.com:135",
            "http://[2001:db8::1]:135",
        ] {
            assert_eq!(check(url), Ok(()), "{url}");
        }
    }

    #[test]
    fn a_listener_on_the_address_itself_is_the_one_that_answers() {
        let v4 = IpAddr::from(Ipv4Addr::LOCALHOST);
        let v6 = IpAddr::from(Ipv6Addr::LOCALHOST);
        let any4 = IpAddr::from(Ipv4Addr::UNSPECIFIED);
        let any6 = IpAddr::from(Ipv6Addr::UNSPECIFIED);
        assert_eq!(reached(&[(any4, 1), (v4, 2), (v6, 3)], v4), [2]);
        assert_eq!(reached(&[(any4, 1), (any6, 2), (v6, 3)], v4), [1, 2]);
        assert_eq!(reached(&[(any4, 1), (any6, 2)], v6), [2]);
        assert!(reached(&[(any4, 1), (v4, 2)], v6).is_empty());
    }
}
