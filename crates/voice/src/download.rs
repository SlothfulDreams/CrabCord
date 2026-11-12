//! A file read while it downloads, so a video can start playing before
//! all of it has arrived, and be moved through freely.
//!
//! The file is fetched in stretches. The first starts at the file's
//! start; a reader that asks for bytes well away from what's arriving (an
//! MP4's index at the end of the file, or where the viewer jumped to) has
//! the file fetched from there as well. Each stretch stops where the next
//! one starts, so nothing kept is fetched twice.
//!
//! Only the file around its readers is kept. What's well behind all of
//! them is let go, and fetched again if one goes back for it, and a
//! stretch pauses once it's far enough ahead of them. While a reader is
//! stuck waiting for bytes, the stretches it isn't waiting for hold back,
//! so the one it needs has the connection to itself.

use std::collections::VecDeque;
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

/// How far beyond what's arriving a read has to be before the file is
/// fetched from there rather than waited for.
const FAR_AHEAD: u64 = 512 * 1024;

/// How many stretches a file is fetched in at most; for one more, the
/// one furthest from where it's needed makes way.
const MAX_STRETCHES: usize = 8;

/// How much is kept behind the reader furthest back, so it can go back a
/// little without the file being fetched again.
const KEEP_BEHIND: u64 = 8 << 20;

/// How far a stretch gets ahead of the reader in it before it pauses...
const KEEP_AHEAD: u64 = 32 << 20;

/// ...and how close that reader has to come before it carries on, so it
/// isn't stopping and starting with every read.
const RESUME_AHEAD: u64 = 16 << 20;

/// What's let go at once, at the least, rather than a little every read.
const LET_GO_AT_ONCE: u64 = 1 << 20;

/// Starts fetching a stretch of the file, from [`Feed::next`] on. It
/// mustn't block.
type Fetch = Box<dyn Fn(Feed) + Send + Sync>;

/// A file being downloaded. Cloning it shares the same file.
#[derive(Clone)]
pub struct Download(Arc<Shared>);

struct Shared {
    /// The file's full length.
    len: u64,
    state: Mutex<State>,
    /// Signalled when bytes arrive, a reader moves or the download fails.
    changed: Condvar,
    /// None for a file that's all here already, of which nothing is let go.
    fetch: Option<Fetch>,
}

#[derive(Default)]
struct State {
    /// What's kept, in the order it sits in the file.
    stretches: Vec<Stretch>,
    readers: Vec<ReaderAt>,
    /// For the next stretch or reader.
    next_id: u64,
    /// A stretch couldn't be fetched out of turn, so the file only
    /// arrives in order, and nothing is let go.
    in_order: bool,
    /// Why no more will arrive, if the download failed or was given up.
    failed: Option<String>,
}

/// Part of the file, fetched from where it started on.
struct Stretch {
    id: u64,
    /// Where in the file `bytes` starts. It moves on as what's behind the
    /// readers is let go.
    start: u64,
    bytes: VecDeque<u8>,
    /// It's being fetched: its [`Feed`] is still about.
    fed: bool,
    /// Paused for being far enough ahead of its reader.
    paused: bool,
}

impl Stretch {
    /// Where the next byte to arrive goes.
    fn end(&self) -> u64 {
        self.start + self.bytes.len() as u64
    }
}

/// Where a reader is.
struct ReaderAt {
    id: u64,
    position: u64,
    /// The stretch it's stuck waiting for bytes of.
    waiting_for: Option<u64>,
}

/// How much a stretch matters to the readers at the moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Urgency {
    /// A reader is stuck until more of it arrives.
    Awaited,
    /// Nobody is stuck; it's fetched for when it's needed.
    Wanted,
    /// It should wait: another stretch is awaited and ought to have the
    /// connection to itself, or this one is far enough ahead.
    Held,
}

impl State {
    fn index_of(&self, id: u64) -> Option<usize> {
        self.stretches.iter().position(|stretch| stretch.id == id)
    }

    /// The stretch `position` falls in, or after: the last that starts at
    /// or before it.
    fn stretch_at(&self, position: u64) -> Option<usize> {
        self.stretches
            .partition_point(|stretch| stretch.start <= position)
            .checked_sub(1)
    }

    /// Where the stretch at `index` stops: where the next one starts, or
    /// the file's end.
    fn limit(&self, index: usize, len: u64) -> u64 {
        self.stretches.get(index + 1).map_or(len, |next| next.start)
    }

    /// Copies what has arrived at `position` into `buffer`; None if nothing
    /// there has arrived.
    fn read_at(&self, position: u64, buffer: &mut [u8]) -> Option<usize> {
        let stretch = &self.stretches[self.stretch_at(position)?];
        let offset = usize::try_from(position - stretch.start).ok()?;
        let (front, back) = stretch.bytes.as_slices();
        let available = match offset.checked_sub(front.len()) {
            None => &front[offset..],
            Some(offset) => back.get(offset..)?,
        };
        if available.is_empty() {
            return None;
        }
        let count = available.len().min(buffer.len());
        buffer[..count].copy_from_slice(&available[..count]);
        Some(count)
    }

    /// How many bytes from `position` on have arrived without a gap,
    /// across the stretches that meet there.
    fn arrived_from(&self, position: u64) -> u64 {
        let Some(mut index) = self.stretch_at(position) else {
            return 0;
        };
        let mut end = position;
        while let Some(stretch) = self.stretches.get(index) {
            if stretch.start > end || stretch.end() <= end {
                break;
            }
            end = stretch.end();
            index += 1;
        }
        end - position
    }

    /// The stretch that will bring the byte at `position` before long, if
    /// one will.
    fn coming(&self, position: u64, len: u64) -> Option<usize> {
        let index = self.stretch_at(position)?;
        let stretch = &self.stretches[index];
        let near = self.in_order || position - stretch.end() <= FAR_AHEAD;
        (stretch.fed && near && position < self.limit(index, len)).then_some(index)
    }

    /// Makes room for a stretch from `position`, letting go of the one
    /// furthest from it that nobody is waiting for.
    fn make_room(&mut self, position: u64) {
        while self.stretches.len() >= MAX_STRETCHES {
            let awaited = |id| self.readers.iter().any(|r| r.waiting_for == Some(id));
            let furthest = self
                .stretches
                .iter()
                .enumerate()
                .filter(|(_, stretch)| !awaited(stretch.id))
                .max_by_key(|(_, stretch)| stretch.start.abs_diff(position))
                .map(|(index, _)| index);
            let Some(furthest) = furthest else {
                return;
            };
            self.stretches.remove(furthest);
        }
    }

    /// Lets go of what's well behind every reader, and of stretches far
    /// ahead of all of them.
    fn let_go(&mut self) {
        if self.in_order {
            return;
        }
        let positions = self.readers.iter().map(|reader| reader.position);
        let (Some(first), Some(last)) = (positions.clone().min(), positions.max()) else {
            return;
        };
        let keep_from = first.saturating_sub(KEEP_BEHIND);
        let keep_to = last.saturating_add(KEEP_AHEAD);
        for stretch in &mut self.stretches {
            let behind = keep_from.min(stretch.end()).saturating_sub(stretch.start);
            if behind >= LET_GO_AT_ONCE || (behind > 0 && behind == stretch.bytes.len() as u64) {
                stretch
                    .bytes
                    .drain(..usize::try_from(behind).unwrap_or(usize::MAX));
                stretch.start += behind;
            }
        }
        self.stretches.retain(|stretch| {
            let emptied = stretch.bytes.is_empty() && !stretch.fed;
            !emptied && stretch.start <= keep_to
        });
    }
}

impl Download {
    /// Starts downloading a file `len` bytes long. `fetch` is called to
    /// fetch it from its start, and again for each stretch wanted from
    /// elsewhere.
    pub fn start(len: u64, fetch: impl Fn(Feed) + Send + Sync + 'static) -> Self {
        let download = Self::with(len, Some(Box::new(fetch)), VecDeque::new());
        let feed = download.add_stretch(&mut download.state(), 0);
        download.fetch(feed);
        download
    }

    /// A file that has already arrived in full.
    pub fn complete(bytes: Vec<u8>) -> Self {
        Self::with(bytes.len() as u64, None, bytes.into())
    }

    fn with(len: u64, fetch: Option<Fetch>, bytes: VecDeque<u8>) -> Self {
        let mut state = State::default();
        if fetch.is_none() {
            state.stretches.push(Stretch {
                id: 0,
                start: 0,
                bytes,
                fed: false,
                paused: false,
            });
        }
        Self(Arc::new(Shared {
            len,
            state: Mutex::new(state),
            changed: Condvar::new(),
            fetch,
        }))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The file's full length.
    pub fn size(&self) -> u64 {
        self.0.len
    }

    /// Adds a stretch to fetch from `position`, and returns what's to
    /// fetch it.
    fn add_stretch(&self, state: &mut State, position: u64) -> Feed {
        state.make_room(position);
        let id = state.next_id;
        state.next_id += 1;
        let index = state.stretch_at(position).map_or(0, |index| index + 1);
        let stretch = Stretch {
            id,
            start: position,
            bytes: VecDeque::new(),
            fed: true,
            paused: false,
        };
        state.stretches.insert(index, stretch);
        Feed {
            download: self.clone(),
            id,
        }
    }

    /// Has a stretch fetched. Not under the lock: what fetches is free to
    /// push straight away.
    fn fetch(&self, feed: Feed) {
        if let Some(fetch) = &self.0.fetch {
            fetch(feed);
        }
    }

    /// Gives the download up: readers waiting for bytes fail with `why`.
    pub fn fail(&self, why: impl Into<String>) {
        self.state().failed.get_or_insert_with(|| why.into());
        self.0.changed.notify_all();
    }

    /// Reads the file from its start, waiting for bytes that haven't
    /// arrived yet.
    pub fn reader(&self) -> Reader {
        let mut state = self.state();
        let id = state.next_id;
        state.next_id += 1;
        state.readers.push(ReaderAt {
            id,
            position: 0,
            waiting_for: None,
        });
        Reader {
            download: self.clone(),
            id,
            position: 0,
        }
    }
}

/// What fetches one stretch of a [`Download`]: told where to fetch from,
/// it's handed what arrives. Dropping it says nothing more is coming.
pub struct Feed {
    download: Download,
    id: u64,
}

impl Feed {
    /// Where in the file to fetch from next, or None once nothing more
    /// is wanted of this stretch: it has reached the next one or the
    /// file's end, it was let go, or the download was given up.
    pub fn next(&self) -> Option<u64> {
        let state = self.download.state();
        if state.failed.is_some() {
            return None;
        }
        let index = state.index_of(self.id)?;
        let end = state.stretches[index].end();
        (end < state.limit(index, self.download.0.len)).then_some(end)
    }

    /// Adds the bytes that arrived next. False once no more are wanted.
    pub fn push(&self, bytes: &[u8]) -> bool {
        let mut state = self.download.state();
        if state.failed.is_some() {
            return false;
        }
        let Some(index) = state.index_of(self.id) else {
            return false;
        };
        let limit = state.limit(index, self.download.0.len);
        let stretch = &mut state.stretches[index];
        let room = usize::try_from(limit.saturating_sub(stretch.end())).unwrap_or(usize::MAX);
        stretch.bytes.extend(&bytes[..bytes.len().min(room)]);
        let wanted = stretch.end() < limit;
        drop(state);
        self.download.0.changed.notify_all();
        wanted
    }

    /// How much this stretch matters to the readers just now.
    pub fn urgency(&self) -> Urgency {
        let mut state = self.download.state();
        let Some(index) = state.index_of(self.id) else {
            return Urgency::Wanted;
        };
        if state.readers.iter().any(|r| r.waiting_for == Some(self.id)) {
            state.stretches[index].paused = false;
            return Urgency::Awaited;
        }
        if state.failed.is_none() && state.readers.iter().any(|r| r.waiting_for.is_some()) {
            return Urgency::Held;
        }
        // How far it's ahead of the reader furthest on in it.
        let (start, limit) = (
            state.stretches[index].start,
            state.limit(index, self.download.0.len),
        );
        let reading = state
            .readers
            .iter()
            .map(|reader| reader.position)
            .filter(|position| (start..limit).contains(position))
            .max();
        let anyone_reads = !state.readers.is_empty();
        let stretch = &mut state.stretches[index];
        let ahead = reading.map(|position| stretch.end().saturating_sub(position));
        stretch.paused = match ahead {
            // Read elsewhere, it waits until a reader comes back to it;
            // with nobody reading at all, the file is only just opening.
            None => anyone_reads,
            Some(ahead) if stretch.paused => ahead > RESUME_AHEAD,
            Some(ahead) => ahead > KEEP_AHEAD,
        };
        if stretch.paused {
            Urgency::Held
        } else {
            Urgency::Wanted
        }
    }

    /// This stretch won't get any further. One fetched out of turn is let
    /// go, and from then on the file only arrives in order; without the
    /// front of the file, or once the stretch before has stopped for it,
    /// the download fails with `why`.
    pub fn give_up(self, why: impl Into<String>) {
        let mut state = self.download.state();
        if let Some(index) = state.index_of(self.id) {
            let can_wait = index > 0 && {
                let before = &state.stretches[index - 1];
                before.fed && before.end() < state.stretches[index].start
            };
            if can_wait {
                state.stretches.remove(index);
                state.in_order = true;
            } else {
                state.failed.get_or_insert_with(|| why.into());
            }
        }
        drop(state);
        self.download.0.changed.notify_all();
    }
}

impl Drop for Feed {
    fn drop(&mut self) {
        let mut state = self.download.state();
        if let Some(index) = state.index_of(self.id) {
            state.stretches[index].fed = false;
        }
        drop(state);
        // A reader waiting on this stretch has it fetched again.
        self.download.0.changed.notify_all();
    }
}

/// Reads a [`Download`], blocking until the bytes asked for arrive.
pub struct Reader {
    download: Download,
    id: u64,
    position: u64,
}

impl Reader {
    /// Watches how much has arrived ahead of this reader.
    pub fn watch(&self) -> ReadAhead {
        ReadAhead {
            download: self.download.clone(),
            id: self.id,
        }
    }

    /// Sets where this reader is, for what's kept to follow it.
    fn moved(&self, state: &mut State) {
        if let Some(reader) = state.readers.iter_mut().find(|r| r.id == self.id) {
            reader.position = self.position;
            reader.waiting_for = None;
        }
    }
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
                self.moved(&mut state);
                state.let_go();
                return Ok(count);
            }
            if let Some(why) = &state.failed {
                return Err(io::Error::other(why.clone()));
            }
            let waiting_for = match state.coming(self.position, shared.len) {
                Some(index) => state.stretches[index].id,
                None if state.in_order || shared.fetch.is_none() => {
                    return Err(io::Error::other("that part of the file can't be fetched"));
                }
                None => {
                    let feed = self.download.add_stretch(&mut state, self.position);
                    drop(state);
                    self.download.fetch(feed);
                    state = self.download.state();
                    continue;
                }
            };
            if let Some(reader) = state.readers.iter_mut().find(|r| r.id == self.id) {
                reader.waiting_for = Some(waiting_for);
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
        self.moved(&mut self.download.state());
        Ok(self.position)
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        let mut state = self.download.state();
        state.readers.retain(|reader| reader.id != self.id);
        drop(state);
        self.download.0.changed.notify_all();
    }
}

/// How much of a [`Download`] has arrived ahead of one of its readers.
pub struct ReadAhead {
    download: Download,
    id: u64,
}

impl ReadAhead {
    /// The bytes that have arrived from where the reader is on, without a
    /// gap. Everything up to the file's end counts as plenty.
    pub fn arrived(&self) -> u64 {
        let state = self.download.state();
        let Some(reader) = state.readers.iter().find(|r| r.id == self.id) else {
            return 0;
        };
        let arrived = state.arrived_from(reader.position);
        if reader.position + arrived >= self.download.0.len {
            u64::MAX
        } else {
            arrived
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;

    /// A download nothing fetches by itself, and what it asks to have
    /// fetched: its front first.
    fn asked(len: u64) -> (Download, Feed, mpsc::Receiver<Feed>) {
        let (asks, asked) = mpsc::channel();
        let download = Download::start(len, move |feed| {
            let _ = asks.send(feed);
        });
        let front = asked.recv().expect("the front is asked for first");
        assert_eq!(front.next(), Some(0));
        (download, front, asked)
    }

    /// Serves `file` as a slow server would: a little at a time, each
    /// stretch on a thread of its own.
    pub(crate) fn served(file: &'static [u8], piece: usize) -> Download {
        Download::start(file.len() as u64, move |feed| {
            std::thread::spawn(move || {
                while let Some(from) = feed.next() {
                    std::thread::sleep(Duration::from_millis(1));
                    let from = from as usize;
                    feed.push(&file[from..file.len().min(from + piece)]);
                }
            });
        })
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

    /// Reads `count` bytes, all of which must have arrived.
    fn skip(reader: &mut Reader, count: u64) {
        io::copy(&mut reader.take(count), &mut io::sink()).unwrap();
    }

    /// Waits for `feed`'s stretch to be in the state wanted.
    fn wait_until(feed: &Feed, urgency: Urgency) {
        let waiting = std::time::Instant::now();
        while feed.urgency() != urgency {
            assert!(
                waiting.elapsed() < Duration::from_secs(5),
                "never {urgency:?}"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn a_complete_file_reads_back_whole() {
        let download = Download::complete(vec![1, 2, 3, 4, 5]);
        assert_eq!(read_all(download.reader()).unwrap(), [1, 2, 3, 4, 5]);
    }

    #[test]
    fn a_reader_waits_for_bytes_still_to_arrive() {
        let (download, front, _asked) = asked(6);
        let reading = reading(&download, 0);
        for piece in [[1, 2], [3, 4], [5, 6]] {
            std::thread::sleep(Duration::from_millis(20));
            front.push(&piece);
        }
        assert_eq!(reading.join().unwrap().unwrap(), [1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn a_read_far_ahead_is_fetched_out_of_turn() {
        let len = FAR_AHEAD + 100;
        let (download, _front, asked) = asked(len);
        let reading = reading(&download, len - 4);
        let tail = asked.recv().unwrap();
        assert_eq!(tail.next(), Some(len - 4));
        assert!(!tail.push(&[9, 8, 7, 6]), "that's the end");
        assert_eq!(reading.join().unwrap().unwrap(), [9, 8, 7, 6]);
    }

    #[test]
    fn a_stretch_stops_where_the_next_starts() {
        let len = FAR_AHEAD + 100;
        let (download, front, asked) = asked(len);
        let reading = reading(&download, len - 4);
        asked.recv().unwrap().push(&[9, 8, 7, 6]);
        reading.join().unwrap().unwrap();

        // The front is sent more than it has room for.
        let sent = vec![1; len as usize];
        assert!(!front.push(&sent), "the file is complete");
        assert_eq!(front.next(), None);
        let mut whole = sent;
        whole.truncate(len as usize - 4);
        whole.extend([9, 8, 7, 6]);
        assert_eq!(read_all(download.reader()).unwrap(), whole);
    }

    #[test]
    fn a_read_just_ahead_waits_rather_than_being_fetched() {
        let (download, front, asked) = asked(8);
        let reading = reading(&download, 4);
        std::thread::sleep(Duration::from_millis(20));
        front.push(&[1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(reading.join().unwrap().unwrap(), [5, 6, 7, 8]);
        assert!(asked.try_recv().is_err());
    }

    #[test]
    fn each_jump_ahead_is_fetched_from_where_it_lands() {
        let len = 4 * FAR_AHEAD;
        let (download, _front, asked) = asked(len);
        // The end first, as for an MP4's index, then a jump to the middle.
        let end = reading(&download, len - 2);
        let tail = asked.recv().unwrap();
        assert_eq!(tail.next(), Some(len - 2));
        let middle = reading(&download, len / 2);
        let jumped = asked.recv().unwrap();
        assert_eq!(jumped.next(), Some(len / 2));

        tail.push(&[7, 7]);
        assert_eq!(end.join().unwrap().unwrap(), [7, 7]);
        // The middle runs up to the end's stretch and no further.
        assert!(!jumped.push(&vec![5; (len / 2) as usize]));
        let read = middle.join().unwrap().unwrap();
        assert_eq!(read.len() as u64, len / 2);
        assert_eq!(read[read.len() - 3..], [5, 7, 7]);
    }

    #[test]
    fn the_stretch_a_reader_waits_for_comes_before_the_rest() {
        let len = 4 * FAR_AHEAD;
        let (download, front, asked) = asked(len);
        assert_eq!(front.urgency(), Urgency::Wanted, "nobody reads yet");
        let reading = reading(&download, len - 2);
        let tail = asked.recv().unwrap();
        // The reader is stuck for the end, so the front holds back.
        wait_until(&tail, Urgency::Awaited);
        assert_eq!(front.urgency(), Urgency::Held);
        tail.push(&[7, 7]);
        reading.join().unwrap().unwrap();
        // With the reader gone, the front carries on.
        assert_eq!(front.urgency(), Urgency::Wanted);
    }

    #[test]
    fn a_stretch_pauses_far_enough_ahead_of_its_reader() {
        let len = 2 * KEEP_AHEAD;
        let (download, front, _asked) = asked(len);
        let mut reader = download.reader();
        front.push(&vec![1; (KEEP_AHEAD + 1) as usize]);
        assert_eq!(front.urgency(), Urgency::Held);
        // Not straight away when the reader moves on...
        skip(&mut reader, 2);
        assert_eq!(front.urgency(), Urgency::Held);
        // ...but once it's well into what's been fetched.
        skip(&mut reader, KEEP_AHEAD - RESUME_AHEAD);
        assert_eq!(front.urgency(), Urgency::Wanted);
    }

    #[test]
    fn what_is_well_behind_the_readers_is_let_go_and_fetched_again() {
        let len = 3 * KEEP_BEHIND;
        let (download, front, asked) = asked(len);
        let file: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
        assert!(!front.push(&file));
        let mut reader = download.reader();
        skip(&mut reader, 2 * KEEP_BEHIND + 10);
        // What's kept behind the reader is about as much as is meant to be.
        let position = 2 * KEEP_BEHIND + 10;
        let behind = position - download.state().stretches[0].start;
        assert!(
            (KEEP_BEHIND..KEEP_BEHIND + LET_GO_AT_ONCE).contains(&behind),
            "kept {behind} behind"
        );

        // Going back has it fetched again, from there.
        reader.seek(SeekFrom::Start(100)).unwrap();
        let rereading = std::thread::spawn(move || {
            let mut bytes = [0; 4];
            reader.read_exact(&mut bytes).map(|()| bytes)
        });
        let again = asked.recv().unwrap();
        assert_eq!(again.next(), Some(100));
        again.push(&file[100..200]);
        assert_eq!(rereading.join().unwrap().unwrap(), file[100..104]);
    }

    #[test]
    fn a_stretch_nobody_fetches_any_more_is_fetched_again_when_read() {
        let (download, front, asked) = asked(100);
        front.push(&[1; 10]);
        // The connection ended without a word.
        drop(front);
        let reading = reading(&download, 0);
        let again = asked.recv().unwrap();
        assert_eq!(again.next(), Some(10));
        again.push(&[2; 90]);
        let read = reading.join().unwrap().unwrap();
        assert_eq!((read[9], read[10], read.len()), (1, 2, 100));
    }

    #[test]
    fn a_stretch_that_cant_be_fetched_is_waited_for_in_order() {
        let len = FAR_AHEAD + 100;
        let (download, front, asked) = asked(len);
        let reading = reading(&download, len - 2);
        asked.recv().unwrap().give_up("no ranges here");
        // The front carries on through where the stretch was.
        let mut whole = vec![1; len as usize - 2];
        whole.extend([4, 2]);
        assert!(!front.push(&whole));
        assert_eq!(reading.join().unwrap().unwrap(), [4, 2]);
    }

    #[test]
    fn losing_a_stretch_the_front_has_stopped_for_fails_the_download() {
        let len = FAR_AHEAD + 100;
        let (download, front, asked) = asked(len);
        let reading = reading(&download, len - 2);
        let tail = asked.recv().unwrap();
        assert!(!front.push(&vec![1; len as usize - 2]));
        tail.give_up("cut off");
        assert_eq!(reading.join().unwrap().unwrap_err().to_string(), "cut off");
    }

    #[test]
    fn giving_up_lets_a_waiting_reader_go() {
        let (download, _front, _asked) = asked(4);
        let reading = reading(&download, 0);
        std::thread::sleep(Duration::from_millis(20));
        download.fail("gone");
        assert_eq!(reading.join().unwrap().unwrap_err().to_string(), "gone");
    }

    #[test]
    fn losing_the_front_fails_the_download() {
        let (download, front, _asked) = asked(4);
        front.give_up("offline");
        assert_eq!(
            read_all(download.reader()).unwrap_err().to_string(),
            "offline"
        );
    }

    #[test]
    fn nothing_more_is_wanted_after_giving_up() {
        let (download, front, _asked) = asked(4);
        download.fail("gone");
        assert!(!front.push(&[1, 2]));
        assert_eq!(front.next(), None);
    }

    #[test]
    fn a_reader_knows_how_much_has_arrived_ahead_of_it() {
        let (download, front, _asked) = asked(20);
        let mut reader = download.reader();
        let ahead = reader.watch();
        front.push(&[0; 10]);
        skip(&mut reader, 4);
        assert_eq!(ahead.arrived(), 6);
        front.push(&[0; 10]);
        assert_eq!(ahead.arrived(), u64::MAX, "all of it, to the end");
    }

    #[test]
    fn a_served_file_reads_back_whole() {
        let file: &[u8] = &[1, 2, 3, 4, 5, 6, 7];
        assert_eq!(read_all(served(file, 2).reader()).unwrap(), file);
    }
}
