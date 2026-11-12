//! A file read while it downloads, so a video can start playing before
//! all of it has arrived.
//!
//! The file arrives front to back. Some formats keep what a player needs
//! first at the end (an MP4's index, often), so a reader that asks for
//! bytes well ahead of the download gets the rest of the file from there
//! fetched out of turn, once, as the "tail".

use std::io::{self, Read, Seek, SeekFrom};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use tokio::sync::mpsc;

/// How far ahead of the download a read has to be before the tail is
/// fetched for it rather than waited for.
const TAIL_AHEAD: u64 = 512 * 1024;

/// A file being downloaded. Cloning it shares the same file.
#[derive(Clone)]
pub struct Download(Arc<Shared>);

struct Shared {
    /// The file's full length.
    len: u64,
    state: Mutex<State>,
    /// Signalled when bytes arrive or the download fails.
    changed: Condvar,
    /// Tells the downloader where a tail is wanted from.
    tail_wanted: mpsc::UnboundedSender<u64>,
}

#[derive(Default)]
struct State {
    /// The file from its start, as far as it has arrived.
    head: Vec<u8>,
    /// The end of the file fetched out of turn: where it starts, and what
    /// has arrived of it.
    tail: Option<(u64, Vec<u8>)>,
    /// A tail has been asked for; there is only ever one.
    tail_asked: bool,
    /// Why no more will arrive, if the download failed or was given up.
    failed: Option<String>,
}

impl State {
    /// Copies what has arrived at `position` into `buffer`; None if nothing
    /// there has arrived yet.
    fn read_at(&self, position: u64, buffer: &mut [u8]) -> Option<usize> {
        let available = arrived(&self.head, 0, position).or_else(|| {
            let (start, tail) = self.tail.as_ref()?;
            arrived(tail, *start, position)
        })?;
        let count = available.len().min(buffer.len());
        buffer[..count].copy_from_slice(&available[..count]);
        Some(count)
    }

    /// Where the head stops being needed: the tail's start, if there's one.
    fn head_end(&self, len: u64) -> u64 {
        self.tail.as_ref().map_or(len, |(start, _)| *start)
    }
}

/// What has arrived from `position` on, of `bytes` that start `start`
/// bytes into the file.
fn arrived(bytes: &[u8], start: u64, position: u64) -> Option<&[u8]> {
    let offset = usize::try_from(position.checked_sub(start)?).ok()?;
    bytes.get(offset..).filter(|rest| !rest.is_empty())
}

impl Download {
    /// A download of a file `len` bytes long, and the positions a tail is
    /// wanted from (at most one is ever sent).
    pub fn new(len: u64) -> (Self, mpsc::UnboundedReceiver<u64>) {
        let (tail_wanted, tails) = mpsc::unbounded_channel();
        let shared = Shared {
            len,
            state: Mutex::default(),
            changed: Condvar::new(),
            tail_wanted,
        };
        (Self(Arc::new(shared)), tails)
    }

    /// A file that has already arrived in full.
    pub fn complete(bytes: Vec<u8>) -> Self {
        let (download, _) = Self::new(bytes.len() as u64);
        download.state().head = bytes;
        download
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Adds the next bytes from the front of the file. False once no more
    /// are wanted: the file is complete, or the download was given up.
    pub fn push(&self, bytes: &[u8]) -> bool {
        let mut state = self.state();
        if state.failed.is_some() {
            return false;
        }
        let end = state.head_end(self.0.len);
        let room = usize::try_from(end.saturating_sub(state.head.len() as u64)).unwrap_or(0);
        state
            .head
            .extend_from_slice(&bytes[..bytes.len().min(room)]);
        let wanted = (state.head.len() as u64) < end;
        drop(state);
        self.0.changed.notify_all();
        wanted
    }

    /// Adds the next bytes of the tail. False once no more are wanted.
    pub fn push_tail(&self, bytes: &[u8]) -> bool {
        let mut state = self.state();
        if state.failed.is_some() {
            return false;
        }
        let len = self.0.len;
        let Some((start, tail)) = state.tail.as_mut() else {
            return false;
        };
        let room = usize::try_from(len.saturating_sub(*start + tail.len() as u64)).unwrap_or(0);
        tail.extend_from_slice(&bytes[..bytes.len().min(room)]);
        let wanted = *start + (tail.len() as u64) < len;
        drop(state);
        self.0.changed.notify_all();
        wanted
    }

    /// The tail can't be fetched, so readers wait for the file to arrive
    /// in order instead.
    pub fn drop_tail(&self) {
        self.state().tail = None;
        self.0.changed.notify_all();
    }

    /// Gives the download up: readers waiting for bytes fail with `why`.
    pub fn fail(&self, why: impl Into<String>) {
        self.state().failed.get_or_insert_with(|| why.into());
        self.0.changed.notify_all();
    }

    /// Reads the file from its start, waiting for bytes that haven't
    /// arrived yet.
    pub fn reader(&self) -> Reader {
        Reader {
            download: self.clone(),
            position: 0,
        }
    }
}

/// Reads a [`Download`], blocking until the bytes asked for arrive.
pub struct Reader {
    download: Download,
    position: u64,
}

impl Read for Reader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let shared = &self.download.0;
        if buffer.is_empty() || self.position >= shared.len {
            return Ok(0);
        }
        let mut state = self.download.state();
        loop {
            if let Some(count) = state.read_at(self.position, buffer) {
                self.position += count as u64;
                return Ok(count);
            }
            if let Some(why) = &state.failed {
                return Err(io::Error::other(why.clone()));
            }
            let far_ahead = self.position > state.head.len() as u64 + TAIL_AHEAD;
            if far_ahead && !state.tail_asked {
                state.tail_asked = true;
                state.tail = Some((self.position, Vec::new()));
                // With nobody downloading, this is a file that never
                // completes; `fail` is how its readers are let go.
                let _ = shared.tail_wanted.send(self.position);
            }
            state = shared
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }
}

impl Seek for Reader {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let len = self.download.0.len;
        let position = match to {
            SeekFrom::Start(position) => Some(position),
            SeekFrom::End(offset) => len.checked_add_signed(offset),
            SeekFrom::Current(offset) => self.position.checked_add_signed(offset),
        };
        self.position = position
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "seek before the start"))?;
        Ok(self.position)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn read_all(mut reader: Reader) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    #[test]
    fn a_complete_file_reads_back_whole() {
        let download = Download::complete(vec![1, 2, 3, 4, 5]);
        assert_eq!(read_all(download.reader()).unwrap(), [1, 2, 3, 4, 5]);
    }

    #[test]
    fn a_reader_waits_for_bytes_still_to_arrive() {
        let (download, _tails) = Download::new(6);
        let reading = std::thread::spawn({
            let reader = download.reader();
            move || read_all(reader)
        });
        for piece in [[1, 2], [3, 4], [5, 6]] {
            std::thread::sleep(Duration::from_millis(20));
            download.push(&piece);
        }
        assert_eq!(reading.join().unwrap().unwrap(), [1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn a_read_far_ahead_asks_for_the_tail_and_gets_it() {
        let len = TAIL_AHEAD + 100;
        let (download, mut tails) = Download::new(len);
        let reading = std::thread::spawn({
            let mut reader = download.reader();
            move || {
                reader.seek(SeekFrom::End(-4))?;
                read_all(reader)
            }
        });
        assert_eq!(tails.blocking_recv(), Some(len - 4));
        download.push_tail(&[9, 8, 7, 6]);
        assert_eq!(reading.join().unwrap().unwrap(), [9, 8, 7, 6]);
    }

    #[test]
    fn the_front_stops_where_the_tail_starts() {
        let len = TAIL_AHEAD + 100;
        let (download, mut tails) = Download::new(len);
        let reading = std::thread::spawn({
            let mut reader = download.reader();
            move || {
                reader.seek(SeekFrom::End(-4))?;
                read_all(reader)
            }
        });
        tails.blocking_recv();
        download.push_tail(&[9, 8, 7, 6]);
        reading.join().unwrap().unwrap();

        let front = vec![1; len as usize - 4];
        assert!(!download.push(&front), "the file is complete");
        let mut whole = front;
        whole.extend([9, 8, 7, 6]);
        assert_eq!(read_all(download.reader()).unwrap(), whole);
    }

    #[test]
    fn a_read_just_ahead_waits_rather_than_asking_for_a_tail() {
        let (download, mut tails) = Download::new(8);
        let reading = std::thread::spawn({
            let mut reader = download.reader();
            move || {
                reader.seek(SeekFrom::Start(4))?;
                read_all(reader)
            }
        });
        std::thread::sleep(Duration::from_millis(20));
        download.push(&[1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(reading.join().unwrap().unwrap(), [5, 6, 7, 8]);
        assert!(tails.try_recv().is_err());
    }

    #[test]
    fn giving_up_lets_a_waiting_reader_go() {
        let (download, _tails) = Download::new(4);
        let reading = std::thread::spawn({
            let reader = download.reader();
            move || read_all(reader)
        });
        std::thread::sleep(Duration::from_millis(20));
        download.fail("gone");
        assert_eq!(reading.join().unwrap().unwrap_err().to_string(), "gone");
    }

    #[test]
    fn nothing_more_is_wanted_after_giving_up() {
        let (download, _tails) = Download::new(4);
        download.fail("gone");
        assert!(!download.push(&[1, 2]));
    }
}
