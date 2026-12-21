//! Optional Unix scratch space for a single live generation. Only the writer
//! accesses it. A bucket collision always compares the entire SHA-256 digest.
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io,
    os::fd::AsRawFd,
    os::unix::fs::{FileExt, MetadataExt},
};

const RECORD: u64 = 48; // digest, previous record number (0 ends chain), checksum

fn checksum(at: u64, payload: &[u8]) -> [u8; 8] {
    let mut h = Sha256::new();
    h.update(at.to_be_bytes());
    h.update(payload);
    h.finalize()[..8].try_into().unwrap()
}

pub(super) struct Replay {
    file: File,
    heads: Vec<u64>,
    records: u64,
}

impl Replay {
    pub(super) fn new(file: File) -> io::Result<Self> {
        let m = file.metadata()?;
        // SAFETY: file owns a live fd. F_GETFL takes no third argument.
        let flags = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETFL) };
        if flags < 0 {
            return Err(io::Error::last_os_error());
        }
        if flags & (libc::O_ACCMODE | libc::O_APPEND) != libc::O_RDWR
            || !m.is_file()
            || m.nlink() != 0
            || m.len() != 0
            || m.mode() & 0o077 != 0
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(Self {
            file,
            heads: Vec::new(),
            records: 0,
        })
    }

    fn bucket(key: &[u8; 32]) -> usize {
        usize::from(u16::from_be_bytes([key[0], key[1]]))
    }

    pub(super) fn contains(&self, key: &[u8; 32]) -> io::Result<bool> {
        let mut at = self.heads.get(Self::bucket(key)).copied().unwrap_or(0);
        while at != 0 {
            let mut row = [0; RECORD as usize];
            self.file.read_exact_at(&mut row, (at - 1) * RECORD)?;
            if row[40..] != checksum(at, &row[..40]) {
                return Err(io::ErrorKind::InvalidData.into());
            }
            if row[..32] == *key {
                return Ok(true);
            }
            let previous = u64::from_le_bytes(row[32..40].try_into().unwrap());
            if previous >= at {
                return Err(io::ErrorKind::InvalidData.into());
            }
            at = previous;
        }
        Ok(false)
    }

    pub(super) fn insert(&mut self, key: &[u8; 32]) -> io::Result<()> {
        if self.contains(key)? {
            return Ok(());
        }
        if self.heads.is_empty() {
            self.heads.resize(65536, 0);
        }
        let head = &mut self.heads[Self::bucket(key)];
        let mut row = [0; RECORD as usize];
        row[..32].copy_from_slice(key);
        row[32..40].copy_from_slice(&head.to_le_bytes());
        let check = checksum(self.records + 1, &row[..40]);
        row[40..].copy_from_slice(&check);
        // Publish the head only after a complete write. Failed writes can be
        // retried at the same offset without corrupting the previous chain.
        self.file.write_all_at(&row, self.records * RECORD)?;
        self.records += 1;
        *head = self.records;
        Ok(())
    }

    pub(super) fn clear(&mut self) {
        self.heads = Vec::new();
        self.records = 0;
        // Even if reclamation fails, no prior chain is reachable.
        let _ = self.file.set_len(0);
    }
}
