//! Whether a disk spins, asked with ATA CHECK POWER MODE through SCSI/ATA Translation (ATA PASS-THROUGH (16) over
//! `SG_IO`): the command doesn't wake a sleeping disk or count as I/O, and costs one ioctl, not a smartctl run.

use std::fs::File;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt as _, OpenOptionsExt as _};
use std::path::Path;

use spindle_varlink::agent::Power;

/// `SG_IO` (`<scsi/sg.h>`).
#[cfg(not(target_env = "musl"))]
const SG_IO: libc::c_ulong = 0x2285;
#[cfg(target_env = "musl")]
const SG_IO: libc::c_int = 0x2285;
/// `SG_DXFER_NONE`: the command moves no data.
const SG_DXFER_NONE: libc::c_int = -1;
/// The command answers at once, whatever the disk's state; this only bounds a bridge that doesn't.
const TIMEOUT_MS: libc::c_uint = 5000;

/// `struct sg_io_hdr` (`<scsi/sg.h>`).
#[repr(C)]
struct SgIoHdr {
    interface_id: libc::c_int,
    dxfer_direction: libc::c_int,
    cmd_len: libc::c_uchar,
    mx_sb_len: libc::c_uchar,
    iovec_count: libc::c_ushort,
    dxfer_len: libc::c_uint,
    dxferp: *mut libc::c_void,
    cmdp: *const libc::c_uchar,
    sbp: *mut libc::c_uchar,
    timeout: libc::c_uint,
    flags: libc::c_uint,
    pack_id: libc::c_int,
    usr_ptr: *mut libc::c_void,
    status: libc::c_uchar,
    masked_status: libc::c_uchar,
    msg_status: libc::c_uchar,
    sb_len_wr: libc::c_uchar,
    host_status: libc::c_ushort,
    driver_status: libc::c_ushort,
    resid: libc::c_int,
    duration: libc::c_uint,
    info: libc::c_uint,
}

/// ATA PASS-THROUGH (16): non-data protocol, `CK_COND` set so the sense data carries the ATA registers, command
/// CHECK POWER MODE (E5h).
const CHECK_POWER_MODE: [u8; 16] = [0x85, 3 << 1, 0x20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xE5, 0];

/// The power state of the disk at `device`, if it is a block device that answers CHECK POWER MODE. Opening it
/// `O_NONBLOCK` and sending the command doesn't wake it.
#[allow(unsafe_code)]
pub fn power(device: &Path) -> Option<Power> {
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(device)
        .ok()?;
    // Only a disk's own node: a stand-in (development) is no device to send commands to.
    if !file.metadata().ok()?.file_type().is_block_device() {
        return None;
    }
    let mut sense = [0u8; 32];
    let mut hdr = SgIoHdr {
        interface_id: libc::c_int::from(b'S'),
        dxfer_direction: SG_DXFER_NONE,
        cmd_len: 16,
        mx_sb_len: 32,
        iovec_count: 0,
        dxfer_len: 0,
        dxferp: std::ptr::null_mut(),
        cmdp: CHECK_POWER_MODE.as_ptr(),
        sbp: sense.as_mut_ptr(),
        timeout: TIMEOUT_MS,
        flags: 0,
        pack_id: 0,
        usr_ptr: std::ptr::null_mut(),
        status: 0,
        masked_status: 0,
        msg_status: 0,
        sb_len_wr: 0,
        host_status: 0,
        driver_status: 0,
        resid: 0,
        duration: 0,
        info: 0,
    };
    // SAFETY: `hdr` is a valid `sg_io_hdr` whose pointers (the 16-byte command, the 32-byte sense buffer it may
    // write `mx_sb_len` bytes of, no data) stay alive and unaliased through the call; `file` is an open descriptor.
    let result = unsafe { libc::ioctl(file.as_raw_fd(), SG_IO, &raw mut hdr) };
    if result != 0 || hdr.host_status != 0 {
        return None;
    }
    of_sense(sense.get(..usize::from(hdr.sb_len_wr))?)
}

/// The power state in the sense data of CHECK POWER MODE sent with `CK_COND`: the ATA registers are in an ATA Status
/// Return descriptor (descriptor format), or in the information field (fixed format, which libata gives by default).
/// `None` if the command failed or the count is no state it defines.
fn of_sense(sense: &[u8]) -> Option<Power> {
    let response = sense.first()? & 0x7F;
    let (status, count) = match response {
        0x72 | 0x73 => {
            let len = usize::from(*sense.get(7)?);
            let mut descriptors = sense.get(8..(8 + len).min(sense.len()))?;
            loop {
                let (&code, rest) = descriptors.split_first()?;
                let size = usize::from(*rest.first()?) + 2;
                if code == 0x09 {
                    let d = descriptors.get(..size)?;
                    break (*d.get(13)?, *d.get(5)?);
                }
                descriptors = descriptors.get(size..)?;
            }
        }
        // Information field present, RECOVERED ERROR with "ATA pass through information available".
        0x70 | 0x71 if sense.get(2)? & 0x0F == 0x01 && sense.get(12..14)? == [0x00, 0x1D] => {
            (*sense.get(4)?, *sense.get(6)?)
        }
        _ => return None,
    };
    // ERR: the disk refused the command.
    if status & 0x01 != 0 {
        return None;
    }
    match count {
        // Standby (00h, or 01h: Standby_y of the extended power conditions), or the NV cache's spun down mode.
        0x00 | 0x01 | 0x40 => Some(Power::Standby),
        // Idle (80h, or Idle_a, Idle_b, Idle_c).
        0x80..=0x83 => Some(Power::Idle),
        // Active or idle, or the NV cache's spun up mode.
        0xFF | 0x41 => Some(Power::Active),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn descriptor(status: u8, count: u8) -> Vec<u8> {
        let mut sense = vec![0x72, 0x01, 0x00, 0x1D, 0, 0, 0, 14];
        sense.extend_from_slice(&[0x09, 0x0C, 0, 0, 0, count, 0, 0, 0, 0, 0, 0, 0, status]);
        sense
    }

    fn fixed(status: u8, count: u8) -> Vec<u8> {
        let mut sense = vec![0u8; 18];
        sense[0] = 0xF0;
        sense[2] = 0x01;
        sense[4] = status;
        sense[6] = count;
        sense[7] = 10;
        sense[13] = 0x1D;
        sense
    }

    #[test]
    fn reads_the_state_from_either_sense_format() {
        for sense in [descriptor as fn(u8, u8) -> Vec<u8>, fixed] {
            assert_eq!(of_sense(&sense(0x50, 0x00)), Some(Power::Standby));
            assert_eq!(of_sense(&sense(0x50, 0x01)), Some(Power::Standby));
            assert_eq!(of_sense(&sense(0x50, 0x80)), Some(Power::Idle));
            assert_eq!(of_sense(&sense(0x50, 0x83)), Some(Power::Idle));
            assert_eq!(of_sense(&sense(0x50, 0xFF)), Some(Power::Active));
            // Refused (ERR), or a count no state is.
            assert_eq!(of_sense(&sense(0x51, 0x00)), None);
            assert_eq!(of_sense(&sense(0x50, 0x10)), None);
        }
    }

    #[test]
    fn finds_the_ata_descriptor_among_others() {
        let mut sense = vec![0x72, 0x01, 0x00, 0x1D, 0, 0, 0, 26];
        // An information descriptor first.
        sense.extend_from_slice(&[0x00, 0x0A, 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        sense.extend_from_slice(&[0x09, 0x0C, 0, 0, 0, 0x00, 0, 0, 0, 0, 0, 0, 0, 0x50]);
        assert_eq!(of_sense(&sense), Some(Power::Standby));
    }

    #[test]
    fn other_sense_isnt_a_state() {
        // ILLEGAL REQUEST, INVALID COMMAND OPERATION CODE: a bridge that doesn't pass ATA commands.
        let mut sense = vec![0u8; 18];
        sense[0] = 0x70;
        sense[2] = 0x05;
        sense[12] = 0x20;
        assert_eq!(of_sense(&sense), None);
        assert_eq!(of_sense(&[0x72, 0x05, 0x20, 0x00, 0, 0, 0, 0]), None);
        assert_eq!(of_sense(&[]), None);
    }

    #[test]
    fn a_stand_in_is_no_device() {
        assert_eq!(power(Path::new("/dev/null")), None);
        assert_eq!(power(Path::new("/nonexistent/sda")), None);
    }
}
