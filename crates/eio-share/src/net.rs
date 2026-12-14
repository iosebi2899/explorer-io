//! Picking the PC's LAN address, the computer name and free disk space.

use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::path::Path;

/// How useful an adapter is for reaching a phone on the same Wi-Fi.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Class {
    /// Physical Ethernet / Wi-Fi.
    Normal = 0,
    /// Overlay networks a phone may also be on (Tailscale, ZeroTier, VPNs).
    Overlay = 1,
    /// Host-only virtual switches (Hyper-V, WSL, Docker, VirtualBox, VMware): useless for phones.
    HostOnly = 2,
}

#[derive(Debug, Clone)]
struct Candidate {
    ip: Ipv4Addr,
    class: Class,
    has_gateway: bool,
    metric: u32,
}

fn classify(names: &str) -> Class {
    let n = names.to_ascii_lowercase();
    const HOST_ONLY: [&str; 9] = [
        "vethernet",
        "hyper-v",
        "virtualbox",
        "vmware",
        "vmnet",
        "wsl",
        "docker",
        "loopback",
        "npcap",
    ];
    const OVERLAY: [&str; 9] = [
        "tailscale",
        "zerotier",
        "vpn",
        "wireguard",
        "tap-windows",
        "openvpn",
        "wintun",
        "hamachi",
        "bluetooth",
    ];
    if HOST_ONLY.iter().any(|k| n.contains(k)) {
        Class::HostOnly
    } else if OVERLAY.iter().any(|k| n.contains(k)) {
        Class::Overlay
    } else {
        Class::Normal
    }
}

fn usable(ip: Ipv4Addr) -> bool {
    !(ip.is_loopback() || ip.is_link_local() || ip.is_unspecified() || ip.is_broadcast() || ip.is_multicast())
}

/// The source address the OS would use for the default route (no packet is sent).
fn default_route_ip() -> Option<Ipv4Addr> {
    let sock = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    sock.connect((Ipv4Addr::new(8, 8, 8, 8), 53)).ok()?;
    match sock.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if usable(ip) => Some(ip),
        _ => None,
    }
}

/// Candidate LAN IPv4 addresses, best first.
///
/// Ordering: physical adapters before overlays (Tailscale/ZeroTier/VPN); adapters with a
/// default gateway first; private ranges (192.168/16, 10/8, 172.16/12) first; the address
/// of the OS default route first; lower interface metric first. Host-only virtual adapters
/// (Hyper-V vEthernet, WSL, Docker, VirtualBox, VMware) are left out unless nothing else exists.
pub fn lan_addresses() -> Vec<IpAddr> {
    let route_ip = default_route_ip();
    let mut cands = adapters();
    if cands.is_empty() {
        if let Some(ip) = route_ip {
            cands.push(Candidate { ip, class: Class::Normal, has_gateway: true, metric: 0 });
        }
    }
    cands.retain(|c| usable(c.ip));
    if cands.iter().any(|c| c.class != Class::HostOnly) {
        cands.retain(|c| c.class != Class::HostOnly);
    }
    cands.sort_by_key(|c| {
        (
            c.class,
            !c.has_gateway,
            !c.ip.is_private(),
            Some(c.ip) != route_ip,
            c.metric,
        )
    });
    let mut out: Vec<IpAddr> = Vec::new();
    for c in cands {
        let ip = IpAddr::V4(c.ip);
        if !out.contains(&ip) {
            out.push(ip);
        }
    }
    out
}

#[cfg(windows)]
fn adapters() -> Vec<Candidate> {
    use windows_sys::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, NO_ERROR};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetAdaptersAddresses, GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST,
        GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, IP_ADAPTER_ADDRESSES_LH,
    };
    use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows_sys::Win32::Networking::WinSock::{AF_INET, SOCKADDR, SOCKADDR_IN};

    const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;
    const IF_TYPE_TUNNEL: u32 = 131;

    unsafe fn ipv4_of(sa: *const SOCKADDR) -> Option<Ipv4Addr> {
        if sa.is_null() || (*sa).sa_family != AF_INET {
            return None;
        }
        let sin = &*(sa as *const SOCKADDR_IN);
        Some(Ipv4Addr::from(sin.sin_addr.S_un.S_addr.to_ne_bytes()))
    }

    unsafe fn wide(p: *const u16) -> String {
        if p.is_null() {
            return String::new();
        }
        let mut len = 0;
        while *p.add(len) != 0 && len < 4096 {
            len += 1;
        }
        String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
    }

    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER | GAA_FLAG_INCLUDE_GATEWAYS;
    // u64 storage keeps the buffer suitably aligned for the structs.
    let mut size: u32 = 32 * 1024;
    let mut buf: Vec<u64>;
    let mut tries = 0;
    loop {
        buf = vec![0u64; (size as usize).div_ceil(8)];
        let ret = unsafe {
            GetAdaptersAddresses(
                AF_INET as u32,
                flags,
                std::ptr::null(),
                buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH,
                &mut size,
            )
        };
        if ret == NO_ERROR {
            break;
        }
        tries += 1;
        if ret != ERROR_BUFFER_OVERFLOW || tries > 4 {
            return Vec::new();
        }
    }

    let mut out = Vec::new();
    let mut p = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
    unsafe {
        while !p.is_null() {
            let a = &*p;
            p = a.Next;
            if a.OperStatus != IfOperStatusUp || a.IfType == IF_TYPE_SOFTWARE_LOOPBACK {
                continue;
            }
            let names = format!("{} | {}", wide(a.FriendlyName), wide(a.Description));
            let mut class = classify(&names);
            if a.IfType == IF_TYPE_TUNNEL && class == Class::Normal {
                class = Class::Overlay;
            }
            let mut has_gateway = false;
            let mut g = a.FirstGatewayAddress;
            while !g.is_null() {
                if let Some(ip) = ipv4_of((*g).Address.lpSockaddr) {
                    if !ip.is_unspecified() {
                        has_gateway = true;
                    }
                }
                g = (*g).Next;
            }
            let mut u = a.FirstUnicastAddress;
            while !u.is_null() {
                if let Some(ip) = ipv4_of((*u).Address.lpSockaddr) {
                    out.push(Candidate { ip, class, has_gateway, metric: a.Ipv4Metric });
                }
                u = (*u).Next;
            }
        }
    }
    out
}

#[cfg(not(windows))]
fn adapters() -> Vec<Candidate> {
    Vec::new()
}

/// The computer's name as users know it (DNS host name, falling back to `COMPUTERNAME`).
pub fn device_name() -> String {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::SystemInformation::{
            ComputerNamePhysicalDnsHostname, GetComputerNameExW,
        };
        let mut buf = [0u16; 256];
        let mut len = buf.len() as u32;
        let ok = unsafe { GetComputerNameExW(ComputerNamePhysicalDnsHostname, buf.as_mut_ptr(), &mut len) };
        if ok != 0 && len > 0 {
            let s = String::from_utf16_lossy(&buf[..len as usize]);
            if !s.trim().is_empty() {
                return s;
            }
        }
    }
    for var in ["COMPUTERNAME", "HOSTNAME"] {
        if let Ok(v) = std::env::var(var) {
            if !v.trim().is_empty() {
                return v;
            }
        }
    }
    "PC".to_string()
}

/// Bytes available to the current user on the volume holding `dir`.
pub fn free_space(dir: &Path) -> Option<u64> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        let wide: Vec<u16> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut avail = 0u64;
        let ok = unsafe {
            GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, std::ptr::null_mut(), std::ptr::null_mut())
        };
        if ok != 0 {
            return Some(avail);
        }
        None
    }
    #[cfg(not(windows))]
    {
        let _ = dir;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classification() {
        assert_eq!(classify("vEthernet (WSL) | Hyper-V Virtual Ethernet Adapter"), Class::HostOnly);
        assert_eq!(classify("Tailscale | Tailscale Tunnel"), Class::Overlay);
        assert_eq!(classify("Wi-Fi | Intel(R) Wi-Fi 6 AX201 160MHz"), Class::Normal);
        assert_eq!(classify("Ethernet 3 | VirtualBox Host-Only Ethernet Adapter"), Class::HostOnly);
    }

    #[test]
    fn addresses_are_usable() {
        let found = lan_addresses();
        println!("LAN candidates: {found:?}, device: {}", device_name());
        for ip in found {
            match ip {
                IpAddr::V4(v4) => assert!(usable(v4), "{v4}"),
                IpAddr::V6(_) => panic!("only IPv4 expected"),
            }
        }
        assert!(!device_name().is_empty());
    }
}
