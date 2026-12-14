use std::net::Ipv4Addr;

#[cfg(any(windows, unix))]
fn usable(address: Ipv4Addr) -> bool {
    !(address.is_unspecified()
        || address.is_loopback()
        || address.is_multicast()
        || address.is_broadcast())
}

#[cfg(windows)]
pub(crate) fn address() -> Option<Ipv4Addr> {
    use std::{mem::MaybeUninit, ptr::null};
    use windows_sys::Win32::{
        Foundation::ERROR_BUFFER_OVERFLOW,
        NetworkManagement::{
            IpHelper::{
                GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER,
                GAA_FLAG_SKIP_MULTICAST, GetAdaptersAddresses, IF_TYPE_ETHERNET_CSMACD,
                IF_TYPE_IEEE80211, IP_ADAPTER_ADDRESSES_LH,
            },
            Ndis::IfOperStatusUp,
        },
        Networking::WinSock::{AF_INET, NldsPreferred, SOCKADDR_IN},
    };

    let flags = GAA_FLAG_INCLUDE_GATEWAYS
        | GAA_FLAG_SKIP_ANYCAST
        | GAA_FLAG_SKIP_DNS_SERVER
        | GAA_FLAG_SKIP_MULTICAST;
    let mut size = 15_000;
    for _ in 0..3 {
        let mut buffer = Vec::<MaybeUninit<IP_ADAPTER_ADDRESSES_LH>>::with_capacity(
            (size as usize).div_ceil(size_of::<IP_ADAPTER_ADDRESSES_LH>()),
        );
        let adapters = buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        let result =
            unsafe { GetAdaptersAddresses(u32::from(AF_INET), flags, null(), adapters, &mut size) };
        if result == ERROR_BUFFER_OVERFLOW {
            continue;
        }
        if result != 0 {
            return None;
        }

        let mut best = None;
        let mut current = adapters;
        while let Some(adapter) = unsafe { current.as_ref() } {
            current = adapter.Next;
            if adapter.OperStatus != IfOperStatusUp
                || !matches!(adapter.IfType, IF_TYPE_ETHERNET_CSMACD | IF_TYPE_IEEE80211)
                || adapter.PhysicalAddressLength == 0
            {
                continue;
            }
            let mut next = adapter.FirstUnicastAddress;
            while let Some(unicast) = unsafe { next.as_ref() } {
                next = unicast.Next;
                let socket = unicast.Address;
                if unicast.DadState != NldsPreferred
                    || socket.lpSockaddr.is_null()
                    || socket.iSockaddrLength < size_of::<SOCKADDR_IN>() as i32
                    || unsafe { (*socket.lpSockaddr).sa_family } != AF_INET
                {
                    continue;
                }
                let socket = unsafe { &*socket.lpSockaddr.cast::<SOCKADDR_IN>() };
                let address = Ipv4Addr::from(unsafe { socket.sin_addr.S_un.S_addr }.to_ne_bytes());
                let key = (
                    address.is_link_local(),
                    adapter.FirstGatewayAddress.is_null(),
                    adapter.Ipv4Metric,
                );
                if usable(address) && best.as_ref().is_none_or(|(previous, _)| key < *previous) {
                    best = Some((key, address));
                }
            }
        }
        return best.map(|(_, address)| address);
    }
    None
}

#[cfg(unix)]
pub(crate) fn address() -> Option<Ipv4Addr> {
    use std::{ffi::CStr, ptr::null_mut};

    let mut interfaces = null_mut();
    if unsafe { libc::getifaddrs(&mut interfaces) } != 0 {
        return None;
    }
    let mut best = None;
    let mut current = interfaces;
    while let Some(interface) = unsafe { current.as_ref() } {
        current = interface.ifa_next;
        let flags = interface.ifa_flags as libc::c_int;
        if flags & libc::IFF_UP == 0 || flags & (libc::IFF_LOOPBACK | libc::IFF_POINTOPOINT) != 0 {
            continue;
        }
        let Some(socket) = (unsafe { interface.ifa_addr.as_ref() }) else {
            continue;
        };
        if socket.sa_family as libc::c_int != libc::AF_INET {
            continue;
        }
        let socket = unsafe { &*interface.ifa_addr.cast::<libc::sockaddr_in>() };
        let address = Ipv4Addr::from(socket.sin_addr.s_addr.to_ne_bytes());
        let name = unsafe { CStr::from_ptr(interface.ifa_name) }.to_string_lossy();
        #[cfg(target_os = "linux")]
        let virtual_device = {
            let device = std::path::Path::new("/sys/class/net").join(name.as_ref());
            if device.join("tun_flags").exists() {
                continue;
            }
            !device.join("device").exists()
        };
        #[cfg(not(target_os = "linux"))]
        let virtual_device = !name.starts_with("en");
        let key = (address.is_link_local(), virtual_device);
        if usable(address) && best.as_ref().is_none_or(|(previous, _)| key < *previous) {
            best = Some((key, address));
        }
    }
    unsafe { libc::freeifaddrs(interfaces) };
    best.map(|(_, address)| address)
}

#[cfg(not(any(windows, unix)))]
pub(crate) fn address() -> Option<Ipv4Addr> {
    None
}
