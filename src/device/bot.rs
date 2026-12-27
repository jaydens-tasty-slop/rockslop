//! USB mass storage Bulk-Only Transport framing (CBW / data / CSW), as both
//! boot ROMs speak it with vendor CDBs. On Windows a ROM on Windows' own
//! disk driver gets the same commands through SCSI pass-through instead.

use super::usb::Link;
use crate::err;
use std::time::Duration;

const CBW_SIG: u32 = 0x4342_5355;
const CSW_SIG: u32 = 0x5342_5355;

/// What the commands go over.
pub enum Pipe {
    /// raw bulk endpoints (libusb)
    Usb(Link),
    /// Windows' own USB disk driver
    #[cfg(windows)]
    Disk(super::spt::Disk),
    /// a simulated player (the tests)
    #[cfg(test)]
    Bench(super::bench::Wire),
}

impl Pipe {
    /// The first (vid, pid) whose serial `want` takes; on Windows, one
    /// libusb can't open goes through Windows' own disk driver, if it can.
    pub fn open(vid: u16, pid: u16, want: impl Fn(Option<&str>) -> bool) -> Result<Pipe, String> {
        #[cfg(test)]
        if let Some(r) = super::bench::open(vid, pid, &want) {
            return r.map(Pipe::Bench);
        }
        match Link::open_with(vid, pid, want) {
            Ok(link) => Ok(Pipe::Usb(link)),
            #[cfg(windows)]
            Err(_) if super::spt::reachable(vid, pid) => Ok(Pipe::Disk(super::spt::Disk::open(vid, pid)?)),
            Err(e) => Err(e),
        }
    }
}

pub struct Bot {
    pipe: Pipe,
    tag: u32,
    /// the Actions ROM wants tag 0 and echoes it
    zero_tag: bool,
    /// SmartLink: residue must be 0 too
    strict: bool,
    /// just reset: the lost command's status may still come first
    late: bool,
}

pub enum Data<'a> {
    None,
    In(usize),
    Out(&'a [u8]),
}

impl Bot {
    pub fn new(pipe: Pipe, zero_tag: bool, strict: bool) -> Bot {
        Bot { pipe, tag: 1, zero_tag, strict, late: false }
    }

    /// Discard anything a previous session left unread.
    pub fn drain(&mut self) {
        match &mut self.pipe {
            Pipe::Usb(link) => link.drain(),
            #[cfg(windows)]
            Pipe::Disk(_) => {}
            #[cfg(test)]
            Pipe::Bench(_) => {}
        }
    }

    /// Back in step with a player that stopped answering: a USB reset, and
    /// whatever was on its way dropped. Err: the player is gone.
    pub fn revive(&mut self, want: impl Fn(Option<&str>) -> bool) -> Result<(), String> {
        match &mut self.pipe {
            Pipe::Usb(link) => link.revive(want)?,
            // (Windows' disk driver resets a disk that doesn't answer itself)
            #[cfg(windows)]
            Pipe::Disk(_) => drop(want),
            #[cfg(test)]
            Pipe::Bench(w) => {
                drop(want);
                w.revive()?;
            }
        }
        self.late = true;
        Ok(())
    }

    pub fn serial(&self) -> Option<String> {
        match &self.pipe {
            Pipe::Usb(link) => link.serial(),
            #[cfg(windows)]
            Pipe::Disk(d) => d.serial.clone(),
            #[cfg(test)]
            Pipe::Bench(w) => w.serial(),
        }
    }

    fn cbw(&self, cdb: &[u8], cdb_len: u8, len: u32, dir_in: bool) -> [u8; 31] {
        let mut b = [0u8; 31];
        b[0..4].copy_from_slice(&CBW_SIG.to_le_bytes());
        b[4..8].copy_from_slice(&(if self.zero_tag { 0 } else { self.tag }).to_le_bytes());
        b[8..12].copy_from_slice(&len.to_le_bytes());
        b[12] = if dir_in { 0x80 } else { 0 };
        b[13] = 0;
        b[14] = cdb_len;
        b[15..15 + cdb.len().min(16)].copy_from_slice(&cdb[..cdb.len().min(16)]);
        b
    }

    /// Full command: returns the IN data (empty for None/Out).
    pub fn exec(&mut self, cdb: &[u8], cdb_len: u8, data: Data, timeout: Duration) -> Result<Vec<u8>, String> {
        let want_tag = if self.zero_tag { 0 } else { self.tag };
        let cbw = self.cbw(cdb, cdb_len, data.len() as u32, matches!(data, Data::In(_)));
        let late = std::mem::take(&mut self.late);
        let r = match &mut self.pipe {
            Pipe::Usb(link) => bulk(link, &cbw, data, want_tag, late, timeout),
            #[cfg(windows)]
            Pipe::Disk(d) => d.exec(cdb, cdb_len, data, timeout),
            #[cfg(test)]
            Pipe::Bench(w) => w.exec(cdb, data).map(|out| (0, 0, out)),
        };
        self.tag = self.tag.wrapping_add(1).max(1);
        let (status, residue, out) = r?;
        if status != 0 || (self.strict && residue != 0) {
            return Err(err!(E221, "command failed (status {status}, residue {residue})"));
        }
        Ok(out)
    }
}

impl Data<'_> {
    fn len(&self) -> usize {
        match self {
            Data::None => 0,
            Data::In(n) => *n,
            Data::Out(d) => d.len(),
        }
    }
}

/// CBW, data, CSW over the bulk pipes: (status, residue, IN data).
fn bulk(link: &mut Link, cbw: &[u8; 31], data: Data, want_tag: u32, late: bool, timeout: Duration) -> Result<(u8, u32, Vec<u8>), String> {
    link.write(cbw, timeout)?;
    let out = match data {
        Data::Out(d) => {
            link.write(d, timeout)?;
            Vec::new()
        }
        Data::In(n) if n > 0 => link.read(n, timeout)?,
        _ => Vec::new(),
    };
    let (status, residue) = csw(|| link.read(13, timeout), want_tag, late)?;
    Ok((status, residue, out))
}

/// The status block for `want_tag`: (status, residue). `late`: one of a
/// command before it, whole but for its tag, is passed over.
fn csw(mut next: impl FnMut() -> Result<Vec<u8>, String>, want_tag: u32, late: bool) -> Result<(u8, u32), String> {
    let mut csw = next()?;
    if late && csw[0..4] == CSW_SIG.to_le_bytes() && csw[4..8] != want_tag.to_le_bytes() {
        csw = next()?;
    }
    let sig = u32::from_le_bytes(csw[0..4].try_into().unwrap());
    let tag = u32::from_le_bytes(csw[4..8].try_into().unwrap());
    let residue = u32::from_le_bytes(csw[8..12].try_into().unwrap());
    if sig != CSW_SIG || tag != want_tag {
        return Err(err!(E220, "bad status block (sig {sig:08x} tag {tag})"));
    }
    Ok((csw[12], residue))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_status_is_passed_over_once_after_a_reset() {
        let block = |tag: u32| [&CSW_SIG.to_le_bytes()[..], &tag.to_le_bytes(), &[0; 5]].concat();
        let read = |tags: &[u32], late| {
            let mut left = tags.iter().map(|&t| block(t));
            (csw(|| left.next().ok_or("no answer".into()), 9, late), left.count())
        };
        assert_eq!(read(&[9, 1], true), (Ok((0, 0)), 1), "its own: nothing more is read");
        assert_eq!(read(&[8, 9], true).0, Ok((0, 0)));
        assert!(read(&[7, 8, 9], true).0.unwrap_err().starts_with("E220"), "one only");
        assert!(read(&[8, 9], false).0.unwrap_err().starts_with("E220"), "no reset before: out of step");
        assert!(csw(|| Ok(vec![0; 13]), 9, true).is_err());
    }
}
