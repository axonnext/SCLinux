//! Asking a drive for its condition directly. Only an administrator can do
//! that, and it only reads. A hard disk that is asleep isn't asked.
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    os::{fd::AsRawFd, unix::fs::OpenOptionsExt},
    path::Path,
    ptr,
};

/// The table that a drive has sent.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) enum Answer {
    Nvme(Vec<u8>),
    /// Whether the drive expects to fail, and its attributes.
    Ata(bool, Vec<u8>),
}

const LENGTH: usize = 512;
/// A drive that takes longer than this is asked again some other time.
const PATIENCE: u32 = 6000;

/// Ask a whole drive, such as `sda`.
pub(crate) fn ask(name: &str) -> Option<Answer> {
    let plain = name.bytes().all(|byte| byte.is_ascii_alphanumeric());
    if name.is_empty() || !plain || !Path::new("/sys/block").join(name).exists() {
        return None;
    }
    let mut options = File::options();
    options
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC);
    let drive = options.open(Path::new("/dev").join(name)).ok()?;
    if name.starts_with("nvme") {
        return nvme(&drive).map(Answer::Nvme);
    }
    if !awake(&drive) {
        return None;
    }
    let mut table = vec![0; LENGTH];
    let request = Request::smart(READ_DATA).with_data();
    request.send(&drive, &mut table)?;
    Some(Answer::Ata(failing(&drive), table))
}

/// `struct nvme_passthru_cmd` of Linux.
#[repr(C)]
#[derive(Default)]
struct Command {
    opcode: u8,
    flags: u8,
    reserved: u16,
    namespace: u32,
    words: [u32; 2],
    metadata: u64,
    address: u64,
    metadata_length: u32,
    length: u32,
    parameters: [u32; 6],
    timeout: u32,
    result: u32,
}

fn nvme(drive: &File) -> Option<Vec<u8>> {
    /// `_IOWR('N', 0x41, struct nvme_passthru_cmd)`
    const SEND: libc::Ioctl = {
        let size = size_of::<Command>() as libc::Ioctl;
        (3 << 30) | (size << 16) | ((b'N' as libc::Ioctl) << 8) | 0x41
    };
    /// Get Log Page, and the page about the drive's health.
    const GET: u8 = 2;
    const HEALTH: u32 = 2;
    let mut page = vec![0u8; LENGTH];
    let mut command = Command {
        opcode: GET,
        namespace: u32::MAX,
        address: page.as_mut_ptr() as u64,
        length: LENGTH as u32,
        timeout: PATIENCE,
        ..Default::default()
    };
    // The length is in words of four bytes, less one.
    command.parameters[0] = ((LENGTH as u32 / 4 - 1) << 16) | HEALTH;
    // SAFETY: the page is as long as the command says, and both stay here until
    // the call returns.
    let sent = unsafe { libc::ioctl(drive.as_raw_fd(), SEND, &raw mut command) };
    (sent == 0).then_some(page)
}

/// `struct sg_io_hdr` of Linux.
#[repr(C)]
struct Header {
    interface: i32,
    direction: i32,
    command_length: u8,
    sense_length: u8,
    vectors: u16,
    length: u32,
    data: *mut u8,
    command: *const u8,
    sense: *mut u8,
    timeout: u32,
    flags: u32,
    number: i32,
    user: *mut u8,
    status: u8,
    masked_status: u8,
    message_status: u8,
    sense_written: u8,
    host_status: u16,
    driver_status: u16,
    rest: i32,
    duration: u32,
    info: u32,
}

const READ_DATA: u8 = 0xd0;
const RETURN_STATUS: u8 = 0xda;

/// A question for a drive with a SATA cable, packed for the way that Linux
/// sends it. USB cases that know this way pass it on.
struct Request([u8; 16]);

impl Request {
    /// Without data. What the drive says is in the sense of the answer.
    fn new(command: u8) -> Self {
        let mut bytes = [0; 16];
        (bytes[0], bytes[1], bytes[2], bytes[14]) = (0x85, 3 << 1, 1 << 5, command);
        Self(bytes)
    }

    fn smart(feature: u8) -> Self {
        let mut request = Self::new(0xb0);
        (request.0[4], request.0[10], request.0[12]) = (feature, 0x4f, 0xc2);
        request
    }

    /// The drive sends one block of data.
    fn with_data(mut self) -> Self {
        (self.0[1], self.0[2], self.0[6]) = (4 << 1, 0b1110, 1);
        self
    }

    /// Returns the sense, which has the registers of the drive in it.
    fn send(&self, drive: &File, data: &mut [u8]) -> Option<[u8; 32]> {
        const SEND: libc::Ioctl = 0x2285;
        let mut sense = [0; 32];
        // SAFETY: every field may be zero.
        let mut header: Header = unsafe { std::mem::zeroed() };
        header.interface = i32::from(b'S');
        header.direction = if data.is_empty() { -1 } else { -3 };
        header.command_length = self.0.len() as u8;
        header.sense_length = sense.len() as u8;
        header.length = data.len() as u32;
        header.data = if data.is_empty() {
            ptr::null_mut()
        } else {
            data.as_mut_ptr()
        };
        header.command = self.0.as_ptr();
        header.sense = sense.as_mut_ptr();
        header.timeout = PATIENCE;
        // SAFETY: the lengths are those of the buffers, which stay here until
        // the call returns.
        let sent = unsafe { libc::ioctl(drive.as_raw_fd(), SEND, &raw mut header) };
        // A check condition comes with the registers, and isn't an error then.
        let fine = matches!(header.status, 0 | 2) && header.host_status == 0;
        let complete = data.is_empty() || (header.status == 0 && header.rest == 0);
        (sent == 0 && fine && complete).then_some(sense)
    }
}

/// The registers of the drive in the sense of an answer: the count, and the
/// middle and the upper part of the place.
fn registers(sense: &[u8; 32]) -> Option<[u8; 3]> {
    let descriptor = sense[0] & 0x7f == 0x72 && sense[8] == 9 && sense[9] >= 12;
    descriptor.then(|| [sense[13], sense[17], sense[19]])
}

/// Whether a hard disk turns. Any drive that doesn't say is awake.
fn awake(drive: &File) -> bool {
    const CHECK_POWER: u8 = 0xe5;
    let sense = Request::new(CHECK_POWER).send(drive, &mut []);
    let state = sense
        .as_ref()
        .and_then(registers)
        .map(|registers| registers[0]);
    !matches!(state, Some(0 | 1))
}

fn failing(drive: &File) -> bool {
    let sense = Request::smart(RETURN_STATUS).send(drive, &mut []);
    let found = sense.as_ref().and_then(registers);
    matches!(found, Some([_, 0xf4, 0x2c]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_questions_have_the_shape_that_linux_expects() {
        assert_eq!(size_of::<Command>(), 72);
        assert_eq!(size_of::<Header>(), 88);
        assert_eq!(
            Request::smart(READ_DATA).with_data().0,
            [
                0x85, 8, 0x0e, 0, 0xd0, 0, 1, 0, 0, 0, 0x4f, 0, 0xc2, 0, 0xb0, 0
            ]
        );
        assert_eq!(
            Request::smart(RETURN_STATUS).0,
            [
                0x85, 6, 0x20, 0, 0xda, 0, 0, 0, 0, 0, 0x4f, 0, 0xc2, 0, 0xb0, 0
            ]
        );
        let mut sense = [0; 32];
        sense[..10].copy_from_slice(&[0x72, 1, 0, 0x1d, 0, 0, 0, 14, 9, 12]);
        (sense[13], sense[17], sense[19]) = (0xff, 0xf4, 0x2c);
        assert_eq!(registers(&sense), Some([0xff, 0xf4, 0x2c]));
        sense[8] = 0;
        assert_eq!(registers(&sense), None);
    }

    #[test]
    fn only_whole_drives_are_asked() {
        for name in ["", "../sda", "sda/1", "nothing", "sda 1"] {
            assert!(ask(name).is_none(), "{name}");
        }
    }
}
