//! FreeBSD network reachability via a `PF_ROUTE` routing socket.
//!
//! Listens for interface, address, and route events on a background thread
//! (`poll` + self-pipe for immediate shutdown) and determines reachability by
//! checking `sysctl(CTL_NET, PF_ROUTE, ..., NET_RT_DUMP)` for a default route
//! (`0.0.0.0/0`, `::/0`, or `/1` split-default VPN routes) on an active
//! non-loopback interface.

#![expect(unsafe_code, reason = "PF_ROUTE, sysctl, pipe2, poll and getifaddrs are the FFI here")]

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::ptr::{null, null_mut, read_unaligned};
use std::thread::JoinHandle;

use crate::exec::thread;
use crate::log_target;
use crate::storage::network_monitor::{MonitorCallback, PlatformMonitor};
use crate::storage::network_status::Status;

const DEBOUNCE_MS: libc::c_int = 50;

struct FreeBsdMonitor {
    wake_write: OwnedFd,
    worker: Option<JoinHandle<()>>,
}

impl PlatformMonitor for FreeBsdMonitor {}

impl Drop for FreeBsdMonitor {
    fn drop(&mut self) {
        let byte: u8 = 1;
        // SAFETY: `wake_write` is the write end of our live self-pipe.
        let _ = unsafe { libc::write(self.wake_write.as_raw_fd(), (&raw const byte).cast(), 1) };
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

pub(super) fn start(callback: MonitorCallback) -> Option<Box<dyn PlatformMonitor>> {
    let route_sock = open_route_socket()?;
    let (wake_read, wake_write) = open_self_pipe()?;

    if let Some(online) = has_default_route() {
        callback(if online { Status::Online } else { Status::Offline }, false);
    }

    let worker = match thread::spawn("NetworkMonitor", move || {
        run_loop(&route_sock, &wake_read, &callback);
    }) {
        Ok(handle) => handle,
        Err(error) => {
            tracing::warn!(target: log_target::GENERAL, error = %error, "Could not spawn FreeBSD network monitor thread");
            return None;
        }
    };

    Some(Box::new(FreeBsdMonitor { wake_write, worker: Some(worker) }))
}

fn open_route_socket() -> Option<OwnedFd> {
    // SAFETY: creating a non-blocking close-on-exec PF_ROUTE socket.
    let fd = unsafe {
        libc::socket(libc::PF_ROUTE, libc::SOCK_RAW | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC, libc::AF_UNSPEC)
    };
    if fd < 0 {
        let error = io::Error::last_os_error();
        tracing::warn!(target: log_target::GENERAL, error = %error, "Could not open PF_ROUTE socket");
        return None;
    }
    // SAFETY: `fd` is a valid newly opened socket.
    let sock = unsafe { OwnedFd::from_raw_fd(fd) };

    let loopback: libc::c_int = 0;
    // SAFETY: `sock` is valid and `loopback` is a `c_int`.
    let _ = unsafe {
        libc::setsockopt(
            sock.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_USELOOPBACK,
            (&raw const loopback).cast(),
            size_of::<libc::c_int>() as libc::socklen_t,
        )
    };
    Some(sock)
}

fn open_self_pipe() -> Option<(OwnedFd, OwnedFd)> {
    let mut fds: [libc::c_int; 2] = [0, 0];
    // SAFETY: `fds` is a valid 2-element array.
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_NONBLOCK | libc::O_CLOEXEC) } != 0 {
        let error = io::Error::last_os_error();
        tracing::warn!(target: log_target::GENERAL, error = %error, "Could not create network monitor pipe");
        return None;
    }
    // SAFETY: both descriptors were returned by `pipe2`.
    Some(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
}

fn run_loop(route_sock: &OwnedFd, wake_read: &OwnedFd, callback: &MonitorCallback) {
    let mut fds = [
        libc::pollfd { fd: route_sock.as_raw_fd(), events: libc::POLLIN, revents: 0 },
        libc::pollfd { fd: wake_read.as_raw_fd(), events: libc::POLLIN, revents: 0 },
    ];
    let mut buf = [0u8; 4096];

    loop {
        fds[0].revents = 0;
        fds[1].revents = 0;
        // SAFETY: `fds` points to 2 valid `pollfd` entries.
        let rc = unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) };
        if rc < 0 {
            if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            break;
        }
        if fds[1].revents & (libc::POLLIN | libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
            break;
        }
        if fds[0].revents & libc::POLLIN == 0 {
            continue;
        }

        let mut relevant = drain_route_events(route_sock.as_raw_fd(), &mut buf);

        loop {
            fds[0].revents = 0;
            fds[1].revents = 0;
            // SAFETY: `fds` points to 2 valid `pollfd` entries.
            let rc = unsafe { libc::poll(fds.as_mut_ptr(), 2, DEBOUNCE_MS) };
            if rc < 0 {
                if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return;
            }
            if fds[1].revents & (libc::POLLIN | libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
                return;
            }
            if rc == 0 {
                break;
            }
            if fds[0].revents & libc::POLLIN != 0 {
                relevant |= drain_route_events(route_sock.as_raw_fd(), &mut buf);
            }
        }

        if relevant && let Some(online) = has_default_route() {
            callback(if online { Status::Online } else { Status::Offline }, true);
        }
    }
}

fn drain_route_events(fd: libc::c_int, buf: &mut [u8]) -> bool {
    let mut relevant = false;
    loop {
        // SAFETY: `fd` is non-blocking and `buf` is valid for `buf.len()` bytes.
        let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
        if n <= 0 {
            break;
        }
        let n = n as usize;
        if n >= size_of::<libc::rt_msghdr>() {
            // SAFETY: bounds checked above.
            let rtm = unsafe { read_unaligned(buf.as_ptr().cast::<libc::rt_msghdr>()) };
            let rtm_type = i32::from(rtm.rtm_type);
            if matches!(
                rtm_type,
                libc::RTM_ADD
                    | libc::RTM_DELETE
                    | libc::RTM_CHANGE
                    | libc::RTM_NEWADDR
                    | libc::RTM_DELADDR
                    | libc::RTM_IFINFO
                    | libc::RTM_IFANNOUNCE
            ) {
                relevant = true;
            }
        }
    }
    relevant
}

fn active_non_loopback_interfaces() -> Option<Vec<u16>> {
    let mut head: *mut libc::ifaddrs = null_mut();
    // SAFETY: `head` receives a linked list freed below.
    if unsafe { libc::getifaddrs(&raw mut head) } != 0 {
        return None;
    }
    let mut active = Vec::new();
    let mut cursor = head;
    while !cursor.is_null() {
        // SAFETY: `cursor` is a valid node from `getifaddrs`.
        let ifa = unsafe { &*cursor };
        let up_running = (libc::IFF_UP | libc::IFF_RUNNING) as u32;
        if !ifa.ifa_name.is_null()
            && (ifa.ifa_flags & up_running) == up_running
            && (ifa.ifa_flags & libc::IFF_LOOPBACK as u32) == 0
        {
            // SAFETY: `ifa_name` is a NUL-terminated string.
            let index = unsafe { libc::if_nametoindex(ifa.ifa_name) };
            if let Ok(index) = u16::try_from(index)
                && index != 0
                && !active.contains(&index)
            {
                active.push(index);
            }
        }
        cursor = ifa.ifa_next;
    }
    // SAFETY: `head` was allocated by `getifaddrs`.
    unsafe { libc::freeifaddrs(head) };
    Some(active)
}

fn has_default_route() -> Option<bool> {
    let active_ifaces = active_non_loopback_interfaces()?;
    if active_ifaces.is_empty() {
        return Some(false);
    }

    let mut mib: [libc::c_int; 6] = [libc::CTL_NET, libc::PF_ROUTE, 0, 0, libc::NET_RT_DUMP, 0];
    let mut len: usize = 0;
    // SAFETY: querying the required buffer size for `NET_RT_DUMP`.
    if unsafe { libc::sysctl(mib.as_mut_ptr(), 6, null_mut(), &raw mut len, null(), 0) } != 0 {
        return None;
    }
    if len == 0 {
        return Some(false);
    }
    let mut buf = vec![0u8; len + 1024];
    let mut actual_len = buf.len();
    // SAFETY: reading `NET_RT_DUMP` into `buf`.
    if unsafe { libc::sysctl(mib.as_mut_ptr(), 6, buf.as_mut_ptr().cast(), &raw mut actual_len, null(), 0) } != 0 {
        return None;
    }
    let data = &buf[..actual_len.min(buf.len())];

    let mut offset = 0usize;
    while offset + size_of::<libc::rt_msghdr>() <= data.len() {
        // SAFETY: bounds checked above.
        let rtm = unsafe { read_unaligned(data.as_ptr().add(offset).cast::<libc::rt_msghdr>()) };
        let msg_len = usize::from(rtm.rtm_msglen);
        if msg_len < size_of::<libc::rt_msghdr>() || offset + msg_len > data.len() {
            break;
        }
        if (rtm.rtm_flags & libc::RTF_UP) != 0
            && active_ifaces.contains(&rtm.rtm_index)
            && is_default_route_msg(&data[offset + size_of::<libc::rt_msghdr>()..offset + msg_len], rtm.rtm_addrs)
        {
            return Some(true);
        }
        offset += msg_len;
    }
    Some(false)
}

fn sa_roundup(sa_len: usize) -> usize {
    let align = size_of::<libc::c_long>();
    if sa_len == 0 { align } else { 1 + ((sa_len - 1) | (align - 1)) }
}

fn is_default_route_msg(addrs_data: &[u8], rtm_addrs: libc::c_int) -> bool {
    if (rtm_addrs & libc::RTA_DST) == 0 {
        return false;
    }
    let mut offset = 0usize;
    let mut dst_is_zero = false;
    let mut dst_family: u8 = 0;
    let mut mask_prefix_le_one = false;

    for bit in [libc::RTA_DST, libc::RTA_GATEWAY, libc::RTA_NETMASK] {
        if (rtm_addrs & bit) == 0 {
            continue;
        }
        if offset + size_of::<libc::sockaddr>() > addrs_data.len() {
            // A short sockaddr (for example, a 0-length netmask) can be smaller
            // than `sockaddr`, so inspect just the 2-byte header when present.
            if offset + 2 > addrs_data.len() {
                break;
            }
        }
        let sa_len = usize::from(addrs_data[offset]);
        let sa_family = addrs_data[offset + 1];
        let step = sa_roundup(sa_len);
        if offset + step > addrs_data.len() {
            break;
        }
        let slice = &addrs_data[offset..offset + sa_len.min(step)];

        if bit == libc::RTA_DST {
            dst_family = sa_family;
            dst_is_zero = sockaddr_is_zero_addr(sa_family, slice);
        } else if bit == libc::RTA_NETMASK {
            mask_prefix_le_one = netmask_prefix_le_one(dst_family, sa_len, slice);
        }
        offset += step;
    }

    dst_is_zero && ((rtm_addrs & libc::RTA_NETMASK) == 0 || mask_prefix_le_one)
}

fn sockaddr_is_zero_addr(family: u8, bytes: &[u8]) -> bool {
    if family == libc::AF_INET as u8 && bytes.len() >= size_of::<libc::sockaddr_in>() {
        // SAFETY: length checked above.
        let sin = unsafe { read_unaligned(bytes.as_ptr().cast::<libc::sockaddr_in>()) };
        return sin.sin_addr.s_addr == 0;
    }
    if family == libc::AF_INET6 as u8 && bytes.len() >= size_of::<libc::sockaddr_in6>() {
        // SAFETY: length checked above.
        let sin6 = unsafe { read_unaligned(bytes.as_ptr().cast::<libc::sockaddr_in6>()) };
        return sin6.sin6_addr.s6_addr == [0u8; 16];
    }
    false
}

fn netmask_prefix_le_one(dst_family: u8, sa_len: usize, bytes: &[u8]) -> bool {
    // BSD encodes a /0 netmask with sa_len == 0.
    if sa_len == 0 {
        return true;
    }
    if dst_family == libc::AF_INET as u8 {
        // In sockaddr_in, sin_addr starts at byte offset 4.
        let addr = bytes.get(4..).unwrap_or(&[]);
        return prefix_bits_le_one(addr, 4);
    }
    if dst_family == libc::AF_INET6 as u8 {
        // In sockaddr_in6, sin6_addr starts at byte offset 8.
        let addr = bytes.get(8..).unwrap_or(&[]);
        return prefix_bits_le_one(addr, 16);
    }
    false
}

fn prefix_bits_le_one(bytes: &[u8], max_len: usize) -> bool {
    let mut ones = 0u32;
    for &b in bytes.iter().take(max_len) {
        ones += b.count_ones();
    }
    ones <= 1
}
