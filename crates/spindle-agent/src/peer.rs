//! Who may call the agent: checked on every connection with the kernel's credentials of the peer (`SO_PEERCRED`,
//! `SO_PEERGROUPS`), not only by the socket file's mode. A process may call when it runs as root, as the agent's own
//! user, or with the socket's group as its primary or one of its supplementary groups (a container given the group
//! with `group_add` has it as a supplementary group).

use std::io;
use std::os::fd::{AsRawFd, BorrowedFd};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peer {
    pub pid: i32,
    pub uid: u32,
    pub gid: u32,
    /// Its supplementary groups.
    pub groups: Vec<u32>,
}

impl Peer {
    pub fn of(fd: BorrowedFd<'_>) -> io::Result<Self> {
        let cred = peer_cred(fd)?;
        Ok(Self {
            pid: cred.pid,
            uid: cred.uid,
            gid: cred.gid,
            groups: peer_groups(fd)?,
        })
    }

    /// Whether it may call an agent running as `uid`, whose socket belongs to group `gid`.
    pub fn admitted(&self, uid: u32, gid: u32) -> bool {
        self.uid == 0 || self.uid == uid || self.gid == gid || self.groups.contains(&gid)
    }
}

#[allow(unsafe_code)]
fn peer_cred(fd: BorrowedFd<'_>) -> io::Result<libc::ucred> {
    let mut cred = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len =
        libc::socklen_t::try_from(std::mem::size_of::<libc::ucred>()).map_err(io::Error::other)?;
    // SAFETY: `cred` is a live, writable `ucred` of `len` bytes for the whole call, `len` points to a valid
    // socklen_t, and `fd` is an open socket borrowed for the call. The kernel writes at most `len` bytes into it.
    let result = unsafe {
        libc::getsockopt(
            fd.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut cred).cast(),
            &raw mut len,
        )
    };
    if result == 0 {
        Ok(cred)
    } else {
        Err(io::Error::last_os_error())
    }
}

/// The peer's supplementary groups (`SO_PEERGROUPS`, Linux 4.13 and later), as group ids of this process' user
/// namespace.
#[allow(unsafe_code)]
fn peer_groups(fd: BorrowedFd<'_>) -> io::Result<Vec<u32>> {
    // Enough for any ordinary process; the kernel says how many it has when it has more, and we ask again.
    let mut groups: Vec<libc::gid_t> = vec![0; 64];
    loop {
        let size = std::mem::size_of_val(groups.as_slice());
        let mut len =
            libc::socklen_t::try_from(size).map_err(|_| io::Error::other("too many groups"))?;
        // SAFETY: `groups` is a live, writable buffer of `len` bytes for the whole call, `len` points to a valid
        // socklen_t, and `fd` is an open socket borrowed for the call. The kernel writes at most `len` bytes into the
        // buffer and the size it used (or needs) into `len`.
        let result = unsafe {
            libc::getsockopt(
                fd.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERGROUPS,
                groups.as_mut_ptr().cast(),
                &raw mut len,
            )
        };
        let used = usize::try_from(len).unwrap_or(0) / std::mem::size_of::<libc::gid_t>();
        if result == 0 {
            groups.truncate(used.min(groups.len()));
            return Ok(groups);
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ERANGE) && used > groups.len() && used <= 65_536 {
            groups.resize(used, 0);
            continue;
        }
        return Err(error);
    }
}

#[cfg(test)]
mod tests {
    use std::os::fd::AsFd;
    use std::os::unix::net::UnixStream;

    use super::*;

    #[test]
    fn own_credentials() {
        let (a, _b) = UnixStream::pair().unwrap();
        let peer = Peer::of(a.as_fd()).unwrap();
        assert_eq!(i64::from(peer.pid), i64::from(std::process::id()));
        assert!(peer.admitted(peer.uid, u32::MAX));
        let stranger = Peer {
            pid: 1,
            uid: 1234,
            gid: 1234,
            groups: vec![5, 6],
        };
        assert!(!stranger.admitted(1000, 7));
        assert!(stranger.admitted(1000, 6));
        assert!(stranger.admitted(1000, 1234));
    }
}
