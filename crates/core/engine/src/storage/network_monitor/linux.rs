//! Linux network reachability via `rtnetlink` (`AF_NETLINK` / `NETLINK_ROUTE`).
//!
//! Subscribes to link, address, and route multicast notifications on a
//! background thread (`poll` + `eventfd` for immediate shutdown) and determines
//! reachability by checking for a unicast default route (`0.0.0.0/0`, `::/0`,
//! or `/1` split-default VPN routes) bound to an active non-loopback interface.

#![expect(unsafe_code, reason = "rtnetlink, eventfd, poll and getifaddrs are the FFI here")]

use std::io;
use std::mem::zeroed;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::ptr::{null_mut, read_unaligned};
use std::thread::JoinHandle;

use crate::exec::thread;
use crate::log_target;
use crate::storage::network_monitor::{MonitorCallback, PlatformMonitor};
use crate::storage::network_status::Status;

const DEBOUNCE_MS: libc::c_int = 50;
const DUMP_TIMEOUT_SECS: libc::time_t = 2;

struct LinuxMonitor {
    wake_fd: OwnedFd,
    worker: Option<JoinHandle<()>>,
}

impl PlatformMonitor for LinuxMonitor {}

impl Drop for LinuxMonitor {
    fn drop(&mut self) {
        let value: u64 = 1;
        // SAFETY: `wake_fd` is a live eventfd; writing 8 bytes wakes `poll`.
        let _ = unsafe { libc::write(self.wake_fd.as_raw_fd(), (&raw const value).cast(), size_of::<u64>()) };
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

pub(super) fn start(callback: MonitorCallback) -> Option<Box<dyn PlatformMonitor>> {
    let event_sock = open_multicast_socket()?;
    let wake_fd = open_eventfd()?;

    if let Some(online) = has_default_route() {
        callback(if online { Status::Online } else { Status::Offline }, false);
    }

    let wake_fd_raw = wake_fd.as_raw_fd();
    let worker = match thread::spawn("NetworkMonitor", move || {
        run_loop(&event_sock, wake_fd_raw, &callback);
    }) {
        Ok(handle) => handle,
        Err(error) => {
            tracing::warn!(target: log_target::GENERAL, error = %error, "Could not spawn Linux network monitor thread");
            return None;
        }
    };

    Some(Box::new(LinuxMonitor { wake_fd, worker: Some(worker) }))
}

fn open_multicast_socket() -> Option<OwnedFd> {
    // SAFETY: creating a non-blocking close-on-exec rtnetlink socket.
    let fd = unsafe {
        libc::socket(libc::AF_NETLINK, libc::SOCK_RAW | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC, libc::NETLINK_ROUTE)
    };
    if fd < 0 {
        let error = io::Error::last_os_error();
        tracing::warn!(target: log_target::GENERAL, error = %error, "Could not open rtnetlink socket");
        return None;
    }
    // SAFETY: `fd` is a newly created valid file descriptor.
    let sock = unsafe { OwnedFd::from_raw_fd(fd) };

    // SAFETY: `sockaddr_nl` is a POD C struct.
    let mut addr: libc::sockaddr_nl = unsafe { zeroed() };
    addr.nl_family = libc::AF_NETLINK as libc::sa_family_t;
    addr.nl_groups = (libc::RTMGRP_LINK
        | libc::RTMGRP_IPV4_IFADDR
        | libc::RTMGRP_IPV6_IFADDR
        | libc::RTMGRP_IPV4_ROUTE
        | libc::RTMGRP_IPV6_ROUTE) as u32;

    // SAFETY: `sock` is valid and `addr` has size `size_of::<sockaddr_nl>()`.
    let rc = unsafe {
        libc::bind(
            sock.as_raw_fd(),
            (&raw const addr).cast::<libc::sockaddr>(),
            size_of::<libc::sockaddr_nl>() as libc::socklen_t,
        )
    };
    if rc < 0 {
        let error = io::Error::last_os_error();
        tracing::warn!(target: log_target::GENERAL, error = %error, "Could not bind rtnetlink multicast groups");
        return None;
    }
    Some(sock)
}

fn open_eventfd() -> Option<OwnedFd> {
    // SAFETY: creating a non-blocking close-on-exec eventfd.
    let fd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
    if fd < 0 {
        let error = io::Error::last_os_error();
        tracing::warn!(target: log_target::GENERAL, error = %error, "Could not create network monitor eventfd");
        return None;
    }
    // SAFETY: `fd` is a newly created valid file descriptor.
    Some(unsafe { OwnedFd::from_raw_fd(fd) })
}

fn run_loop(event_sock: &OwnedFd, wake_fd: libc::c_int, callback: &MonitorCallback) {
    let mut fds = [
        libc::pollfd { fd: event_sock.as_raw_fd(), events: libc::POLLIN, revents: 0 },
        libc::pollfd { fd: wake_fd, events: libc::POLLIN, revents: 0 },
    ];
    let mut buf = [0u8; 8192];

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

        drain_socket(event_sock.as_raw_fd(), &mut buf);

        // Coalesce rapid link/address/route bursts from DHCP or NetworkManager.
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
                drain_socket(event_sock.as_raw_fd(), &mut buf);
            }
        }

        if let Some(online) = has_default_route() {
            callback(if online { Status::Online } else { Status::Offline }, true);
        }
    }
}

fn drain_socket(fd: libc::c_int, buf: &mut [u8]) {
    loop {
        // SAFETY: `fd` is non-blocking; `buf` is valid for `buf.len()` bytes.
        let n = unsafe { libc::recv(fd, buf.as_mut_ptr().cast(), buf.len(), 0) };
        if n < 0 {
            let err = io::Error::last_os_error();
            // On ENOBUFS the kernel dropped multicast messages; drain again and
            // let the full route snapshot recover the current state.
            if err.raw_os_error() == Some(libc::ENOBUFS) {
                continue;
            }
            break;
        }
        if n == 0 {
            break;
        }
    }
}

/// Returns the indices of non-loopback interfaces that are currently `UP` and
/// `RUNNING`.
fn active_non_loopback_interfaces() -> Option<Vec<u32>> {
    let mut head: *mut libc::ifaddrs = null_mut();
    // SAFETY: `head` receives an allocated `ifaddrs` linked list freed below.
    if unsafe { libc::getifaddrs(&raw mut head) } != 0 {
        return None;
    }
    let mut active = Vec::new();
    let mut cursor = head;
    while !cursor.is_null() {
        // SAFETY: `cursor` is a valid node in the list returned by `getifaddrs`.
        let ifa = unsafe { &*cursor };
        let up_running = (libc::IFF_UP | libc::IFF_RUNNING) as u32;
        if !ifa.ifa_name.is_null()
            && (ifa.ifa_flags & up_running) == up_running
            && (ifa.ifa_flags & libc::IFF_LOOPBACK as u32) == 0
        {
            // SAFETY: `ifa_name` is a NUL-terminated interface name.
            let index = unsafe { libc::if_nametoindex(ifa.ifa_name) };
            if index != 0 && !active.contains(&index) {
                active.push(index);
            }
        }
        cursor = ifa.ifa_next;
    }
    // SAFETY: `head` was allocated by `getifaddrs`.
    unsafe { libc::freeifaddrs(head) };
    Some(active)
}

/// `struct rtmsg` from `<linux/rtnetlink.h>`.
#[repr(C)]
#[derive(Clone, Copy)]
struct RtMsg {
    rtm_family: u8,
    rtm_dst_len: u8,
    rtm_src_len: u8,
    rtm_tos: u8,
    rtm_table: u8,
    rtm_protocol: u8,
    rtm_scope: u8,
    rtm_type: u8,
    rtm_flags: u32,
}

/// `struct rtnexthop` from `<linux/rtnetlink.h>`.
#[repr(C)]
#[derive(Clone, Copy)]
struct RtNexthop {
    rtnh_len: u16,
    rtnh_flags: u8,
    rtnh_hops: u8,
    rtnh_ifindex: i32,
}

const _: () = assert!(size_of::<RtMsg>() == 12);
const _: () = assert!(size_of::<RtNexthop>() == 8);

#[repr(C)]
struct RouteDumpRequest {
    hdr: libc::nlmsghdr,
    rtm: RtMsg,
}

const fn align4(len: usize) -> usize {
    (len + 3) & !3
}

/// Queries the kernel routing table (`RTM_GETROUTE`) for any unicast default
/// route (`0.0.0.0/0`, `::/0`, or `/1` split-default VPN routes) routed out of
/// an active non-loopback interface.
fn has_default_route() -> Option<bool> {
    let active_ifaces = active_non_loopback_interfaces()?;
    if active_ifaces.is_empty() {
        return Some(false);
    }

    // SAFETY: opening a short-lived rtnetlink socket for a route dump.
    let fd = unsafe { libc::socket(libc::AF_NETLINK, libc::SOCK_RAW | libc::SOCK_CLOEXEC, libc::NETLINK_ROUTE) };
    if fd < 0 {
        return None;
    }
    // SAFETY: `fd` is a valid newly opened socket.
    let sock = unsafe { OwnedFd::from_raw_fd(fd) };

    let timeout = libc::timeval { tv_sec: DUMP_TIMEOUT_SECS, tv_usec: 0 };
    // SAFETY: `sock` is valid and `timeout` is a `timeval`.
    let _ = unsafe {
        libc::setsockopt(
            sock.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_RCVTIMEO,
            (&raw const timeout).cast(),
            size_of::<libc::timeval>() as libc::socklen_t,
        )
    };

    // SAFETY: POD C structs.
    let mut req: RouteDumpRequest = unsafe { zeroed() };
    req.hdr.nlmsg_len = size_of::<RouteDumpRequest>() as u32;
    req.hdr.nlmsg_type = libc::RTM_GETROUTE;
    req.hdr.nlmsg_flags = (libc::NLM_F_REQUEST | libc::NLM_F_DUMP) as u16;
    req.hdr.nlmsg_seq = 1;
    req.rtm.rtm_family = libc::AF_UNSPEC as u8;

    // SAFETY: `sock` is valid and `req` has size `size_of::<RouteDumpRequest>()`.
    let sent = unsafe { libc::send(sock.as_raw_fd(), (&raw const req).cast(), size_of::<RouteDumpRequest>(), 0) };
    if sent < 0 {
        return None;
    }

    let mut buf = [0u8; 16384];
    let mut found_default = false;
    loop {
        // SAFETY: `sock` is valid and `buf` is valid for `buf.len()` bytes.
        let n = unsafe { libc::recv(sock.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len(), 0) };
        if n <= 0 {
            return if found_default { Some(true) } else { None };
        }
        let data = &buf[..n as usize];
        let mut offset = 0usize;
        while offset + size_of::<libc::nlmsghdr>() <= data.len() {
            // SAFETY: bounds checked above; `read_unaligned` handles alignment.
            let hdr = unsafe { read_unaligned(data.as_ptr().add(offset).cast::<libc::nlmsghdr>()) };
            let msg_len = hdr.nlmsg_len as usize;
            if msg_len < size_of::<libc::nlmsghdr>() || offset + msg_len > data.len() {
                break;
            }
            if hdr.nlmsg_type == libc::NLMSG_DONE as u16 {
                return Some(found_default);
            }
            if hdr.nlmsg_type == libc::NLMSG_ERROR as u16 {
                return if found_default { Some(true) } else { None };
            }
            if hdr.nlmsg_type == libc::RTM_NEWROUTE && !found_default {
                let payload = &data[offset + size_of::<libc::nlmsghdr>()..offset + msg_len];
                if route_is_usable_default(payload, &active_ifaces) {
                    found_default = true;
                }
            }
            let step = align4(msg_len);
            if step == 0 {
                break;
            }
            offset = offset.saturating_add(step);
        }
    }
}

fn route_is_usable_default(payload: &[u8], active_ifaces: &[u32]) -> bool {
    if payload.len() < size_of::<RtMsg>() {
        return false;
    }
    // SAFETY: bounds checked above.
    let rtm = unsafe { read_unaligned(payload.as_ptr().cast::<RtMsg>()) };
    let family_ok = rtm.rtm_family == libc::AF_INET as u8 || rtm.rtm_family == libc::AF_INET6 as u8;
    if !family_ok || rtm.rtm_type != libc::RTN_UNICAST || rtm.rtm_dst_len > 1 {
        return false;
    }

    let attrs = &payload[align4(size_of::<RtMsg>())..];
    let mut offset = 0usize;
    while offset + size_of::<libc::rtattr>() <= attrs.len() {
        // SAFETY: bounds checked above.
        let rta = unsafe { read_unaligned(attrs.as_ptr().add(offset).cast::<libc::rtattr>()) };
        let rta_len = rta.rta_len as usize;
        if rta_len < size_of::<libc::rtattr>() || offset + rta_len > attrs.len() {
            break;
        }
        let val = &attrs[offset + size_of::<libc::rtattr>()..offset + rta_len];
        if rta.rta_type == libc::RTA_OIF && val.len() >= size_of::<u32>() {
            // SAFETY: bounds checked above.
            let oif = unsafe { read_unaligned(val.as_ptr().cast::<u32>()) };
            if active_ifaces.contains(&oif) {
                return true;
            }
        } else if rta.rta_type == libc::RTA_MULTIPATH && multipath_uses_active(val, active_ifaces) {
            return true;
        }
        let step = align4(rta_len);
        if step == 0 {
            break;
        }
        offset = offset.saturating_add(step);
    }
    false
}

fn multipath_uses_active(mut data: &[u8], active_ifaces: &[u32]) -> bool {
    while data.len() >= size_of::<RtNexthop>() {
        // SAFETY: bounds checked above.
        let nh = unsafe { read_unaligned(data.as_ptr().cast::<RtNexthop>()) };
        let nh_len = nh.rtnh_len as usize;
        if nh_len < size_of::<RtNexthop>() || nh_len > data.len() {
            break;
        }
        if let Ok(oif) = u32::try_from(nh.rtnh_ifindex)
            && active_ifaces.contains(&oif)
        {
            return true;
        }
        let step = align4(nh_len);
        if step == 0 || step > data.len() {
            break;
        }
        data = &data[step..];
    }
    false
}
