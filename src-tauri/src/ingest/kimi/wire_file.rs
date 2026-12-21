use std::{fmt, io, path::Path};

#[derive(Debug)]
struct ChangedFile;
impl fmt::Display for ChangedFile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("file changed; use a new stream to replay")
    }
}
impl std::error::Error for ChangedFile {}

pub(crate) fn is_changed(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|cause| cause.is::<ChangedFile>())
}

use super::{Checkpoint, Progress, SyncError, WireBatch};

pub(crate) const MAX_LINE_BYTES: usize = 256 * 1024;
pub(crate) const MAX_BATCH_BYTES: usize = 1024 * 1024;
pub(crate) const MAX_LINES: usize = 256;

#[derive(Clone, Copy)]
pub(crate) enum Selection {
    Wire,
    Jsonl,
}

#[derive(Default)]
pub(crate) struct Window<'a> {
    pub permit: Option<crate::sync::Permit<'a>>,
    pub expected_cursor: Option<u64>,
    pub horizon: Option<u64>,
    pub discovered_stream: Option<&'a str>,
    pub recent: Option<&'a mut crate::recent::Observation>,
    pub stage: Option<&'a mut Stage>,
    pub projection: Option<&'a crate::ledger::FileProjection<'a>>,
}

#[derive(Default)]
pub(crate) struct Stage {
    mode: StageMode,
    seal: Option<FileSeal>,
    physical_file: Option<(u64, u64)>,
    lines: usize,
    rolling: Option<sha2::Sha256>,
    pub batches: Vec<crate::ledger::PreparedBatch>,
}

#[derive(Default)]
enum StageMode {
    #[default]
    Small,
    Scan,
    Import {
        bytes: u64,
        lines: usize,
        members: usize,
    },
}

struct FileSeal {
    root: std::path::PathBuf,
    relative: std::path::PathBuf,
    selection: Selection,
    prefix: Checkpoint,
}

impl Stage {
    pub(crate) fn scan() -> Self {
        Self {
            mode: StageMode::Scan,
            rolling: Some(sha2::Sha256::default()),
            ..Self::default()
        }
    }

    // Like a scan this uses a rolling hash between batches, but keeps
    // prepared facts for a second pass under the ledger's writer lock.
    pub(crate) fn import(bytes: u64, lines: usize, members: usize) -> Self {
        Self {
            mode: StageMode::Import {
                bytes,
                lines,
                members,
            },
            ..Self::scan()
        }
    }

    pub(crate) fn remaining_members(&self) -> Option<usize> {
        match self.mode {
            StageMode::Import { members, .. } => Some(members),
            _ => None,
        }
    }

    pub(crate) fn reserve_members(&mut self, count: usize) -> Result<(), crate::ledger::Error> {
        if let StageMode::Import { members, .. } = &mut self.mode {
            *members = members
                .checked_sub(count)
                .ok_or(crate::ledger::Error::PreviewLimit)?;
        }
        Ok(())
    }

    fn limits(&self) -> (u64, usize) {
        match self.mode {
            StageMode::Small => (MAX_BATCH_BYTES as u64, 4 * MAX_LINES),
            StageMode::Scan => (u64::MAX, usize::MAX),
            StageMode::Import { bytes, lines, .. } => (bytes, lines),
        }
    }

    pub(crate) fn is_scan(&self) -> bool {
        matches!(self.mode, StageMode::Scan)
    }

    pub(crate) fn physical_file(&self) -> Option<(u64, u64)> {
        self.physical_file
    }

    // Final pathname sweep after the last (potentially long) prefix hash.
    // A still-open descriptor can continue to refer to an unlinked file.
    pub(crate) fn recheck_path(&self) -> Result<bool, SyncError> {
        #[cfg(unix)]
        {
            let seal = self
                .seal
                .as_ref()
                .ok_or_else(|| SyncError::Input(io::ErrorKind::InvalidInput.into()))?;
            unix::recheck_path(seal).map_err(SyncError::Input)
        }
        #[cfg(not(unix))]
        Err(SyncError::Input(io::ErrorKind::Unsupported.into()))
    }

    pub(crate) fn has_appends(&self) -> Result<bool, SyncError> {
        let seal = self
            .seal
            .as_ref()
            .ok_or_else(|| SyncError::Input(io::ErrorKind::InvalidInput.into()))?;
        #[cfg(unix)]
        return unix::verify(seal).map_err(SyncError::Input);
        #[cfg(not(unix))]
        {
            let _ = seal;
            Err(SyncError::Input(io::ErrorKind::Unsupported.into()))
        }
    }
}

pub(crate) struct Receipt {
    pub progress: Progress,
    pub horizon: u64,
    pub flagged_lines: u64,
    pub effects: crate::ledger::Effects,
}

impl WireBatch {
    pub(crate) fn receipt(&self, previous: Option<&Checkpoint>) -> Receipt {
        Receipt {
            horizon: self.horizon,
            flagged_lines: 0,
            effects: crate::ledger::Effects::default(),
            progress: Progress {
                from: previous.map_or(0, |p| p.offset),
                through: self.next.offset,
                complete_lines: self.lines.len(),
                partial_tail: self.tail_stamp.is_some(),
            },
        }
    }
}

pub(crate) fn read_batch(
    root: &Path,
    relative: &Path,
    previous: Option<&Checkpoint>,
    selection: Selection,
    window: &mut Window<'_>,
) -> Result<WireBatch, SyncError> {
    let actual = previous.map_or(0, |p| p.offset);
    if let Some(expected) = window.expected_cursor
        && expected != actual
    {
        return Err(SyncError::Ledger(crate::ledger::Error::CursorConflict {
            expected,
            actual,
        }));
    }
    let batch =
        read_selected(root, relative, previous, selection, window).map_err(SyncError::Input)?;
    if let Some(stage) = &mut window.stage {
        stage.lines += batch.lines.len();
        if stage.lines > stage.limits().1 {
            return Err(SyncError::Input(io::ErrorKind::FileTooLarge.into()));
        }
        let prefix = match &batch.tail_stamp {
            Some(stamp) => Checkpoint {
                offset: batch.horizon,
                stamp: stamp.clone(),
            },
            None => batch.next.clone(),
        };
        stage.seal = Some(FileSeal {
            root: root.into(),
            relative: relative.into(),
            selection,
            prefix,
        });
    }
    Ok(batch)
}

#[cfg(unix)]
use unix::read_selected;

#[cfg(not(unix))]
fn read_selected(
    _root: &Path,
    _relative: &Path,
    _previous: Option<&Checkpoint>,
    _selection: Selection,
    _window: &Window<'_>,
) -> io::Result<WireBatch> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "safe wire file access is unavailable on this platform",
    ))
}

#[cfg(unix)]
pub(crate) mod unix {
    use std::{
        ffi::{CString, OsStr},
        fmt::Write as _,
        fs::{File, Metadata},
        io::{self, BufRead, BufReader, Read},
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::{ffi::OsStrExt, fs::MetadataExt},
        },
        path::{Component, Path},
        time::UNIX_EPOCH,
    };

    use sha2::{Digest, Sha256};

    use super::{Checkpoint, MAX_BATCH_BYTES, MAX_LINE_BYTES, MAX_LINES, Selection, WireBatch};

    const WIRE_NAME: &str = "wire.jsonl";
    pub(crate) const DIRECTORY: libc::c_int =
        libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    const MAX_LINE_BUFFER: usize = MAX_LINE_BYTES + 1; // potential CR before LF

    pub(crate) fn open_at(directory: &File, name: &OsStr, flags: libc::c_int) -> io::Result<File> {
        let name = CString::new(name.as_bytes()).map_err(|_| io::ErrorKind::InvalidInput)?;
        // The directory handle and NUL-terminated name remain live across openat.
        let fd =
            unsafe { libc::openat(directory.as_raw_fd(), name.as_ptr(), libc::O_RDONLY | flags) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // A successful openat returns a new descriptor owned by the caller.
        Ok(unsafe { File::from_raw_fd(fd) })
    }

    pub(crate) fn open_discovered(directory: &File, name: &OsStr) -> io::Result<File> {
        let c_name = CString::new(name.as_bytes()).map_err(|_| io::ErrorKind::InvalidInput)?;
        let mut info = std::mem::MaybeUninit::<libc::stat>::uninit();
        // Reject special files before opening, then verify the actual descriptor against swaps.
        let result = unsafe {
            libc::fstatat(
                directory.as_raw_fd(),
                c_name.as_ptr(),
                info.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        if result != 0 {
            return Err(io::Error::last_os_error());
        }
        // Successful fstatat initialized the stat buffer.
        let info = unsafe { info.assume_init() };
        if info.st_mode & libc::S_IFMT != libc::S_IFREG || info.st_nlink != 1 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let file = open_at(
            directory,
            name,
            libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
        )?;
        let actual = file.metadata()?;
        if !actual.is_file()
            || actual.nlink() != 1
            || i128::from(actual.ino()) != i128::from(info.st_ino)
            || i128::from(actual.dev()) != i128::from(info.st_dev)
        {
            return Err(changed());
        }
        Ok(file)
    }

    pub(crate) fn open_file(
        root: &Path,
        relative: &Path,
        selection: Selection,
    ) -> io::Result<File> {
        let invalid_path = || {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                match selection {
                    Selection::Wire => "invalid wire path",
                    Selection::Jsonl => "invalid JSONL path",
                },
            )
        };
        let mut parts = relative.components();
        let Some(Component::Normal(name)) = parts.next_back() else {
            return Err(invalid_path());
        };
        let valid_name = match selection {
            Selection::Wire => name == OsStr::new(WIRE_NAME),
            Selection::Jsonl => name.as_bytes().ends_with(b".jsonl"),
        };
        if root.as_os_str().is_empty()
            || !valid_name
            || !relative.as_os_str().as_bytes().ends_with(name.as_bytes())
            || parts
                .clone()
                .any(|part| !matches!(part, Component::Normal(_) | Component::CurDir))
        {
            return Err(invalid_path());
        }
        // O_NOFOLLOW only protects the final component of each open. Walk the
        // selected root too, including when reopening a previously sealed plan.
        let mut directory = File::open(if root.is_absolute() { "/" } else { "." })?;
        for part in root.components().chain(parts) {
            match part {
                Component::Normal(name) => directory = open_at(&directory, name, DIRECTORY)?,
                Component::RootDir | Component::CurDir => (),
                _ => return Err(invalid_path()),
            }
        }
        // Explicit selection and confirmation require the same checks as discovery.
        open_discovered(&directory, name)
    }

    fn changed() -> io::Error {
        io::Error::new(io::ErrorKind::InvalidData, super::ChangedFile)
    }

    pub(crate) fn generation_key(metadata: &Metadata) -> String {
        let mut stream = String::from("file-v1-");
        for byte in Sha256::digest(generation(metadata)) {
            write!(&mut stream, "{byte:02x}").expect("writing to a String cannot fail");
        }
        stream
    }

    fn generation(metadata: &Metadata) -> String {
        let birth = metadata
            .created()
            .ok()
            .and_then(|created| created.duration_since(UNIX_EPOCH).ok())
            .map(|since| since.as_nanos());
        format!("v1:{}:{}:{birth:?}:", metadata.dev(), metadata.ino())
    }

    fn stamp(metadata: &Metadata, hash: &Sha256) -> String {
        let mut encoded = generation(metadata);
        for byte in hash.clone().finalize() {
            write!(&mut encoded, "{byte:02x}").expect("writing to a String cannot fail");
        }
        encoded
    }

    pub(super) fn recheck_path(seal: &super::FileSeal) -> io::Result<bool> {
        let file = open_file(&seal.root, &seal.relative, seal.selection)?;
        let metadata = file.metadata()?;
        if metadata.len() < seal.prefix.offset
            || !seal.prefix.stamp.starts_with(&generation(&metadata))
        {
            return Err(changed());
        }
        Ok(metadata.len() > seal.prefix.offset)
    }

    pub(super) fn verify(seal: &super::FileSeal) -> io::Result<bool> {
        let file = open_file(&seal.root, &seal.relative, seal.selection)?;
        let size = seal.prefix.offset;
        if file.metadata()?.len() < size {
            return Err(changed());
        }
        let mut hash = Sha256::new();
        let mut input = (&file).take(size);
        let mut buffer = [0; 32 * 1024];
        while input.limit() != 0 {
            let count = input.read(&mut buffer)?;
            if count == 0 {
                return Err(changed());
            }
            hash.update(&buffer[..count]);
        }
        let metadata = file.metadata()?;
        if metadata.len() < size || seal.prefix.stamp != stamp(&metadata, &hash) {
            return Err(changed());
        }
        Ok(metadata.len() > size)
    }

    pub(super) fn read_selected(
        root: &Path,
        relative: &Path,
        previous: Option<&Checkpoint>,
        selection: Selection,
        window: &mut super::Window<'_>,
    ) -> io::Result<WireBatch> {
        use std::io::{Seek, SeekFrom};
        let mut file = open_file(root, relative, selection)?;
        let metadata = file.metadata()?;
        if let Some(stage) = window.stage.as_mut() {
            // Bind to the opened descriptor, not a path alias or caller-supplied stream.
            let id = (metadata.dev(), metadata.ino());
            if *stage.physical_file.get_or_insert(id) != id {
                return Err(changed());
            }
        }
        if window
            .discovered_stream
            .is_some_and(|key| key != generation_key(&metadata))
        {
            return Err(changed());
        }
        if let Some(recent) = window.recent.as_mut() {
            recent
                .generation
                .get_or_insert_with(|| generation_key(&metadata));
        }
        let size = window.horizon.unwrap_or(metadata.len());
        if window.stage.as_ref().is_some_and(|s| size > s.limits().0) {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        if size > metadata.len() {
            return Err(changed());
        }
        let mut offset = previous.map_or(0, |checkpoint| checkpoint.offset);
        if offset > size {
            return Err(changed());
        }
        // A scan's provisional hash is safe only because the whole frozen prefix is
        // independently verified before publication. Durable sync still rereads it.
        let resume = window
            .stage
            .as_deref()
            .filter(|s| s.seal.is_some())
            .and_then(|s| s.rolling.as_ref());
        let skip = if resume.is_some() { offset } else { 0 };
        if skip != 0 {
            file.seek(SeekFrom::Start(skip))?;
        }
        let mut input = BufReader::new((&file).take(size - skip));
        let mut hash = resume.cloned().unwrap_or_default();
        let mut remaining = offset - skip;
        while remaining != 0 {
            let chunk = input.fill_buf()?;
            if chunk.is_empty() {
                return Err(changed());
            }
            let used = (chunk.len() as u64).min(remaining) as usize;
            hash.update(&chunk[..used]);
            input.consume(used);
            remaining -= used as u64;
        }
        if previous.is_some_and(|checkpoint| checkpoint.stamp != stamp(&metadata, &hash)) {
            return Err(changed());
        }

        let mut lines = Vec::new();
        let mut retained = 0;
        let mut tail_stamp = None;
        // Leave space for one whole line before starting it, including a possible partial tail.
        'batch: while offset < size
            && lines.len() < MAX_LINES
            && retained <= MAX_BATCH_BYTES - MAX_LINE_BUFFER
        {
            let mut scanned = offset;
            let mut line = Some(Vec::new());
            let mut line_hash = hash.clone();
            loop {
                let chunk = input.fill_buf()?;
                if chunk.is_empty() {
                    if scanned != size {
                        return Err(changed());
                    }
                    tail_stamp = Some(stamp(&metadata, &line_hash));
                    break 'batch;
                }
                // Search only this borrowed slice; the reader advances after hashing.
                let mut rest = chunk;
                let used = rest.skip_until(b'\n')?;
                let newline = chunk[..used].ends_with(b"\n");
                let body = used - usize::from(newline);
                if let Some(bytes) = &mut line {
                    let needed = bytes.len() + body;
                    if needed > MAX_LINE_BUFFER {
                        line = None;
                    } else {
                        if needed > bytes.capacity() {
                            let capacity = needed.next_power_of_two().min(MAX_LINE_BUFFER);
                            bytes.reserve_exact(capacity - bytes.len());
                        }
                        bytes.extend_from_slice(&chunk[..body]);
                    }
                }
                line_hash.update(&chunk[..used]);
                input.consume(used);
                scanned += used as u64;
                if newline {
                    if let Some(bytes) = &mut line
                        && bytes.last() == Some(&b'\r')
                    {
                        bytes.pop();
                    }
                    let line = line.filter(|bytes| bytes.len() <= MAX_LINE_BYTES);
                    retained += line.as_ref().map_or(0, Vec::capacity);
                    lines.push(crate::kimi::WireLine {
                        offset,
                        bytes: line,
                        prefix_digest: line_hash.clone().finalize().into(),
                    });
                    offset = scanned;
                    hash = line_hash;
                    break;
                }
            }
        }
        if file.metadata()?.len() < size {
            return Err(changed());
        }
        if let Some(rolling) = window.stage.as_mut().and_then(|s| s.rolling.as_mut()) {
            *rolling = hash.clone();
        }
        Ok(WireBatch {
            horizon: size,
            next: Checkpoint {
                offset,
                stamp: stamp(&metadata, &hash),
            },
            lines,
            tail_stamp,
        })
    }
}
