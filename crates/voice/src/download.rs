//! A file read while it downloads, so a video can start playing before
//! all of it has arrived.
//!
//! The file arrives front to back. A reader that asks for bytes well
//! ahead of what has arrived (an MP4's index at the end of the file, or
//! where the viewer jumped to) has the file fetched from there out of
//! turn. Each such stretch stops where the next one starts, so every byte
//! is downloaded once. While a reader is waiting for bytes, the stretches
//! it isn't waiting for are held back, so the one it needs has the
//! connection to itself.

use std::io::{self, Read, Seek, SeekFrom};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

/// How far ahead of what has arrived a read has to be before the file is
/// fetched from there rather than waited for.
const FAR_AHEAD: u64 = 512 * 1024;

/// How many stretches a file is fetched in at most; a read ahead of all
/// of them then waits for the nearest.
const MAX_STRETCHES: usize = 8;

/// Starts fetching the file from a byte on, into the download it's given
/// with [`Download::push`]. It mustn't block.
type Fetch = Box<dyn Fn(u64, Download) + Send + Sync>;

/// A file being downloaded. Cloning it shares the same file.
#[derive(Clone)]
pub struct Download(Arc<Shared>);

struct Shared {
    /// The file's full length.
    len: u64,
    state: Mutex<State>,
    /// Signalled when bytes arrive or the download fails.
    changed: Condvar,
    fetch: Fetch,
}

struct State {
    /// What has arrived, in the order it sits in the file. The first
    /// starts at the file's start, and is always there.
    stretches: Vec<Stretch>,
    /// The stretches readers are waiting for bytes of, by where they
    /// start; one entry for each reader waiting.
    awaited: Vec<u64>,
    /// A stretch couldn't be fetched out of turn, so no more are tried.
    in_order: bool,
    /// Why no more will arrive, if the download failed or was given up.
    failed: Option<String>,
}

/// How much a stretch matters to the readers at the moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Urgency {
    /// A reader is stuck until more of it arrives.
    Awaited,
    /// Nobody is stuck; it's fetched for when it's needed.
    Wanted,
    /// A reader is stuck for want of another stretch, which ought to have
    /// the connection to itself.
    Held,
}

/// Part of the file, fetched from `start` on.
struct Stretch {
    start: u64,
    bytes: Vec<u8>,
}

impl Stretch {
    /// Where the next byte to arrive goes.
    fn end(&self) -> u64 {
        self.start + self.bytes.len() as u64
    }
}

impl State {
    /// The stretch `position` falls in, or after: the last that starts at
    /// or before it.
    fn stretch_at(&self, position: u64) -> usize {
        self.stretches
            .partition_point(|stretch| stretch.start <= position)
            .saturating_sub(1)
    }

    /// Copies what has arrived at `position` into `buffer`; None if nothing
    /// there has arrived yet.
    fn read_at(&self, position: u64, buffer: &mut [u8]) -> Option<usize> {
        let stretch = &self.stretches[self.stretch_at(position)];
        let offset = usize::try_from(position - stretch.start).ok()?;
        let available = stretch.bytes.get(offset..).filter(|b| !b.is_empty())?;
        let count = available.len().min(buffer.len());
        buffer[..count].copy_from_slice(&available[..count]);
        Some(count)
    }
}

impl Download {
    /// Starts downloading a file `len` bytes long. `fetch` is called to
    /// fetch it from its start, and again for each stretch wanted out of
    /// turn; it's given the byte to fetch from and where to push to.
    pub fn start(len: u64, fetch: impl Fn(u64, Self) + Send + Sync + 'static) -> Self {
        let download = Self::waiting(len, Box::new(fetch));
        (download.0.fetch)(0, download.clone());
        download
    }

    /// A file that has already arrived in full.
    pub fn complete(bytes: Vec<u8>) -> Self {
        let download = Self::waiting(bytes.len() as u64, Box::new(|_, _| {}));
        download.state().stretches[0].bytes = bytes;
        download
    }

    fn waiting(len: u64, fetch: Fetch) -> Self {
        let front = Stretch {
            start: 0,
            bytes: Vec::new(),
        };
        Self(Arc::new(Shared {
            len,
            state: Mutex::new(State {
                stretches: vec![front],
                awaited: Vec::new(),
                in_order: false,
                failed: None,
            }),
            changed: Condvar::new(),
            fetch,
        }))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Adds the next bytes of the stretch fetched from `from`. False once
    /// no more are wanted: it has reached the next stretch or the end of
    /// the file, or the download was given up.
    pub fn push(&self, from: u64, bytes: &[u8]) -> bool {
        let mut state = self.state();
        if state.failed.is_some() {
            return false;
        }
        let Ok(index) = state
            .stretches
            .binary_search_by_key(&from, |stretch| stretch.start)
        else {
            return false;
        };
        let limit = state
            .stretches
            .get(index + 1)
            .map_or(self.0.len, |next| next.start);
        let stretch = &mut state.stretches[index];
        let room = usize::try_from(limit.saturating_sub(stretch.end())).unwrap_or(usize::MAX);
        stretch
            .bytes
            .extend_from_slice(&bytes[..bytes.len().min(room)]);
        let wanted = stretch.end() < limit;
        drop(state);
        self.0.changed.notify_all();
        wanted
    }

    /// How far the stretch fetched from `from` has got: where in the file
    /// its next byte goes. None if nothing more is wanted of it: the
    /// stretch is no more, or the download was given up.
    pub fn fetched_to(&self, from: u64) -> Option<u64> {
        let state = self.state();
        if state.failed.is_some() {
            return None;
        }
        let index = state
            .stretches
            .binary_search_by_key(&from, |stretch| stretch.start)
            .ok()?;
        Some(state.stretches[index].end())
    }

    /// How much the stretch fetched from `from` matters to the readers
    /// just now.
    pub fn urgency(&self, from: u64) -> Urgency {
        let state = self.state();
        if state.awaited.contains(&from) {
            Urgency::Awaited
        } else if state.awaited.is_empty() || state.failed.is_some() {
            Urgency::Wanted
        } else {
            Urgency::Held
        }
    }

    /// The stretch fetched from `from` won't get any further. One fetched
    /// out of turn is forgotten, and from then on readers wait for the
    /// file to arrive in order; without the front of the file, or once
    /// the stretch before has stopped for it, the download fails with
    /// `why`.
    pub fn give_up(&self, from: u64, why: impl Into<String>) {
        let mut state = self.state();
        let index = state
            .stretches
            .binary_search_by_key(&from, |stretch| stretch.start);
        match index {
            Ok(index) if index > 0 && state.stretches[index - 1].end() < from => {
                state.stretches.remove(index);
                state.in_order = true;
            }
            Ok(_) => {
                state.failed.get_or_insert_with(|| why.into());
            }
            Err(_) => {}
        }
        drop(state);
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
            let nearest = state.stretch_at(self.position);
            let far_ahead = self.position - state.stretches[nearest].end() > FAR_AHEAD;
            if far_ahead && !state.in_order && state.stretches.len() < MAX_STRETCHES {
                let stretch = Stretch {
                    start: self.position,
                    bytes: Vec::new(),
                };
                state.stretches.insert(nearest + 1, stretch);
                // Not under the lock: what fetches is free to push.
                drop(state);
                (shared.fetch)(self.position, self.download.clone());
                state = self.download.state();
                continue;
            }
            let awaited = state.stretches[nearest].start;
            state.awaited.push(awaited);
            state = shared
                .changed
                .wait(state)
                .unwrap_or_else(PoisonError::into_inner);
            if let Some(index) = state.awaited.iter().position(|start| *start == awaited) {
                state.awaited.swap_remove(index);
            }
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
pub(crate) mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;

    /// A download nothing fetches by itself, and the bytes it has asked
    /// to be fetched from.
    fn asked(len: u64) -> (Download, mpsc::Receiver<u64>) {
        let (asks, asked) = mpsc::channel();
        let download = Download::start(len, move |from, _| {
            let _ = asks.send(from);
        });
        assert_eq!(asked.recv(), Ok(0), "the front is asked for first");
        (download, asked)
    }

    /// Serves `file` as a slow server would: a little at a time, each
    /// stretch on a thread of its own. Returns the download and where
    /// stretches were asked for from.
    pub(crate) fn served(file: &'static [u8], piece: usize) -> (Download, mpsc::Receiver<u64>) {
        let (asks, asked) = mpsc::channel();
        let download = Download::start(file.len() as u64, move |from, download| {
            let _ = asks.send(from);
            std::thread::spawn(move || {
                for bytes in file[from as usize..].chunks(piece) {
                    std::thread::sleep(Duration::from_millis(1));
                    if !download.push(from, bytes) {
                        break;
                    }
                }
            });
        });
        (download, asked)
    }

    fn read_all(mut reader: Reader) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    /// A reader on a thread of its own, reading from `from` to the end.
    fn reading(download: &Download, from: u64) -> std::thread::JoinHandle<io::Result<Vec<u8>>> {
        let mut reader = download.reader();
        std::thread::spawn(move || {
            reader.seek(SeekFrom::Start(from))?;
            read_all(reader)
        })
    }

    #[test]
    fn a_complete_file_reads_back_whole() {
        let download = Download::complete(vec![1, 2, 3, 4, 5]);
        assert_eq!(read_all(download.reader()).unwrap(), [1, 2, 3, 4, 5]);
    }

    #[test]
    fn a_reader_waits_for_bytes_still_to_arrive() {
        let (download, _asked) = asked(6);
        let reading = reading(&download, 0);
        for piece in [[1, 2], [3, 4], [5, 6]] {
            std::thread::sleep(Duration::from_millis(20));
            download.push(0, &piece);
        }
        assert_eq!(reading.join().unwrap().unwrap(), [1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn a_read_far_ahead_is_fetched_out_of_turn() {
        let len = FAR_AHEAD + 100;
        let (download, asked) = asked(len);
        let reading = reading(&download, len - 4);
        assert_eq!(asked.recv(), Ok(len - 4));
        assert!(!download.push(len - 4, &[9, 8, 7, 6]), "that's the end");
        assert_eq!(reading.join().unwrap().unwrap(), [9, 8, 7, 6]);
    }

    #[test]
    fn a_stretch_stops_where_the_next_starts() {
        let len = FAR_AHEAD + 100;
        let (download, asked) = asked(len);
        let reading = reading(&download, len - 4);
        asked.recv().unwrap();
        download.push(len - 4, &[9, 8, 7, 6]);
        reading.join().unwrap().unwrap();

        // The front is sent more than it has room for.
        let front = vec![1; len as usize];
        assert!(!download.push(0, &front), "the file is complete");
        let mut whole = front;
        whole.truncate(len as usize - 4);
        whole.extend([9, 8, 7, 6]);
        assert_eq!(read_all(download.reader()).unwrap(), whole);
    }

    #[test]
    fn a_read_just_ahead_waits_rather_than_being_fetched() {
        let (download, asked) = asked(8);
        let reading = reading(&download, 4);
        std::thread::sleep(Duration::from_millis(20));
        download.push(0, &[1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(reading.join().unwrap().unwrap(), [5, 6, 7, 8]);
        assert!(asked.try_recv().is_err());
    }

    #[test]
    fn each_jump_ahead_is_fetched_from_where_it_lands() {
        let len = 4 * FAR_AHEAD;
        let (download, asked) = asked(len);
        // The end first, as for an MP4's index, then a jump to the middle.
        let end = reading(&download, len - 2);
        assert_eq!(asked.recv(), Ok(len - 2));
        let middle = reading(&download, len / 2);
        assert_eq!(asked.recv(), Ok(len / 2));

        download.push(len - 2, &[7, 7]);
        assert_eq!(end.join().unwrap().unwrap(), [7, 7]);
        // The middle runs up to the end's stretch and no further.
        let rest = vec![5; (len / 2) as usize];
        assert!(!download.push(len / 2, &rest));
        let read = middle.join().unwrap().unwrap();
        assert_eq!(read.len() as u64, len / 2);
        assert_eq!(read[read.len() - 3..], [5, 7, 7]);
    }

    #[test]
    fn the_stretch_a_reader_waits_for_comes_before_the_rest() {
        let len = 4 * FAR_AHEAD;
        let (download, asked) = asked(len);
        assert_eq!(download.urgency(0), Urgency::Wanted);
        let reading = reading(&download, len - 2);
        asked.recv().unwrap();
        // The reader is stuck for the end, so the front holds back, once
        // the reader has got as far as waiting.
        let waiting = std::time::Instant::now();
        while download.urgency(0) != Urgency::Held {
            assert!(waiting.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(download.urgency(len - 2), Urgency::Awaited);
        assert_eq!(download.fetched_to(len - 2), Some(len - 2));
        download.push(len - 2, &[7]);
        assert_eq!(download.fetched_to(len - 2), Some(len - 1));
        download.push(len - 2, &[7]);
        reading.join().unwrap().unwrap();
        assert_eq!(download.urgency(0), Urgency::Wanted);
    }

    #[test]
    fn a_stretch_that_cant_be_fetched_is_waited_for_in_order() {
        let len = FAR_AHEAD + 100;
        let (download, asked) = asked(len);
        let reading = reading(&download, len - 2);
        asked.recv().unwrap();
        download.give_up(len - 2, "no ranges here");
        // The front carries on through where the stretch was.
        let mut whole = vec![1; len as usize - 2];
        whole.extend([4, 2]);
        assert!(!download.push(0, &whole));
        assert_eq!(reading.join().unwrap().unwrap(), [4, 2]);
    }

    #[test]
    fn losing_a_stretch_the_front_has_stopped_for_fails_the_download() {
        let len = FAR_AHEAD + 100;
        let (download, asked) = asked(len);
        let reading = reading(&download, len - 2);
        asked.recv().unwrap();
        assert!(!download.push(0, &vec![1; len as usize - 2]));
        download.give_up(len - 2, "cut off");
        assert_eq!(reading.join().unwrap().unwrap_err().to_string(), "cut off");
    }

    #[test]
    fn giving_up_lets_a_waiting_reader_go() {
        let (download, _asked) = asked(4);
        let reading = reading(&download, 0);
        std::thread::sleep(Duration::from_millis(20));
        download.fail("gone");
        assert_eq!(reading.join().unwrap().unwrap_err().to_string(), "gone");
    }

    #[test]
    fn losing_the_front_fails_the_download() {
        let (download, _asked) = asked(4);
        download.give_up(0, "offline");
        assert_eq!(
            read_all(download.reader()).unwrap_err().to_string(),
            "offline"
        );
    }

    #[test]
    fn nothing_more_is_wanted_after_giving_up() {
        let (download, _asked) = asked(4);
        assert_eq!(download.fetched_to(0), Some(0));
        download.fail("gone");
        assert!(!download.push(0, &[1, 2]));
        assert_eq!(download.fetched_to(0), None);
    }

    #[test]
    fn a_served_file_reads_back_whole() {
        let file: &[u8] = &[1, 2, 3, 4, 5, 6, 7];
        let (download, _asked) = served(file, 2);
        assert_eq!(read_all(download.reader()).unwrap(), file);
    }
}
