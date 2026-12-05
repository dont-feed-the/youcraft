//! One rendition of a video as a single MP4 file to download, picture and sound together, laid
//! out without copying a byte of media.
//!
//! The site keeps each rendition's picture, and the sound they share, in CMAF track files of their
//! own. FilmCraft's progressive writer lays the download out: `ftyp`, one `mdat` holding the
//! samples of both tracks, interleaved from one keyframe of the picture to the next, then the
//! `moov` that indexes them. It writes into a [`Layout`], which keeps the bytes the writer makes
//! itself and, of each sample, only where it lies in its track file: a file of any length is known
//! by its boxes and a list of spans, and any range of its bytes is read from the track files on
//! demand. A download resumes where it stopped, and the site stores nothing more.

use std::cell::Cell;
use std::fs::File;
use std::io::{self, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::Path;
use std::rc::Rc;

use filmcraft_isobmff::{
    Brand, ByteSource, Mp4File, Mp4Writer, TrackConfig, TrackKind, WriteSample, WriterOptions,
};

use crate::Error;

/// The largest sample a track file may hold.
const MAX_SAMPLE: u32 = 64 << 20;
/// How many bytes of a track file are read at once.
const BLOCK: u64 = 256 << 10;

/// Which track file a span of the download lies in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    Picture,
    Sound,
}

/// Bytes of a track file: `length` from `offset`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Span {
    source: Source,
    offset: u64,
    length: u64,
}

/// What a part of the download is made of.
#[derive(Debug)]
enum Content {
    /// Bytes the writer made: the boxes.
    Made(Vec<u8>),
    /// Samples, copied from a track file.
    Copied(Span),
}

/// A part of the download, from `start`.
#[derive(Debug)]
struct Piece {
    start: u64,
    content: Content,
}

impl Piece {
    fn len(&self) -> u64 {
        match &self.content {
            Content::Made(bytes) => bytes.len() as u64,
            Content::Copied(span) => span.length,
        }
    }
}

fn invalid(why: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, why)
}

/// The file the writer believes it writes: its own bytes kept, each sample's bytes replaced by
/// the span they come from, which `sample` announces before the writer writes them.
struct Layout {
    pieces: Vec<Piece>,
    position: u64,
    end: u64,
    sample: Rc<Cell<Option<Span>>>,
}

impl Layout {
    /// Append the sample's span, joined to the span before it where it continues it.
    fn append(&mut self, span: Span) {
        if let Some(Piece {
            content: Content::Copied(last),
            ..
        }) = self.pieces.last_mut()
            && last.source == span.source
            && last.offset.checked_add(last.length) == Some(span.offset)
        {
            last.length = last.length.saturating_add(span.length);
        } else {
            self.pieces.push(Piece {
                start: self.end,
                content: Content::Copied(span),
            });
        }
    }

    /// Write `bytes` over bytes the writer made before, as it does to patch a box's size.
    fn overwrite(&mut self, bytes: &[u8]) -> io::Result<()> {
        let index = self
            .pieces
            .partition_point(|piece| piece.start <= self.position)
            .checked_sub(1)
            .ok_or_else(|| invalid("a write before the file"))?;
        let piece = self
            .pieces
            .get_mut(index)
            .ok_or_else(|| invalid("no piece"))?;
        let Content::Made(made) = &mut piece.content else {
            return Err(invalid("a write over a sample"));
        };
        let from = usize::try_from(self.position - piece.start).map_err(|_| invalid("far"))?;
        let target = from
            .checked_add(bytes.len())
            .and_then(|to| made.get_mut(from..to))
            .ok_or_else(|| invalid("a write across pieces"))?;
        target.copy_from_slice(bytes);
        Ok(())
    }
}

impl Write for Layout {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let length = bytes.len() as u64;
        if let Some(span) = self.sample.take() {
            if self.position != self.end || span.length != length {
                return Err(invalid("a sample written out of place"));
            }
            self.append(span);
        } else if self.position < self.end {
            self.overwrite(bytes)?;
        } else if self.position == self.end {
            match self.pieces.last_mut() {
                Some(Piece {
                    content: Content::Made(made),
                    ..
                }) => made.extend_from_slice(bytes),
                _ => self.pieces.push(Piece {
                    start: self.end,
                    content: Content::Made(bytes.to_vec()),
                }),
            }
        } else {
            return Err(invalid("a write past the end"));
        }
        self.position = self.position.saturating_add(length);
        self.end = self.end.max(self.position);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Seek for Layout {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let position = match to {
            SeekFrom::Start(position) => Some(position),
            SeekFrom::Current(delta) => self.position.checked_add_signed(delta),
            SeekFrom::End(delta) => self.end.checked_add_signed(delta),
        };
        self.position = position
            .filter(|&position| position <= self.end)
            .ok_or_else(|| invalid("a seek out of the file"))?;
        Ok(self.position)
    }
}

/// One track of a track file, as the download takes it.
struct Track {
    source: Source,
    file: Mp4File,
}

impl Track {
    fn open(path: &Path, source: Source, kind: TrackKind) -> Result<(File, Track), Error> {
        let file = File::open(path).map_err(|e| Error::io(path, &e))?;
        let parsed = filmcraft_isobmff::open(&file).map_err(|e| Error::Decode(e.to_string()))?;
        if parsed.tracks.len() != 1 || parsed.tracks.first().map(|t| t.kind) != Some(kind) {
            return Err(Error::Decode(format!(
                "{}: not one {kind:?} track",
                path.display()
            )));
        }
        Ok((
            file,
            Track {
                source,
                file: parsed,
            },
        ))
    }

    fn track(&self) -> Result<&filmcraft_isobmff::Track, Error> {
        self.file
            .tracks
            .first()
            .ok_or_else(|| Error::Decode("no track".into()))
    }

    /// How the writer is to make the track again: its sample entry, timescale, language and the
    /// start its edit list gives the media.
    fn config(&self) -> Result<TrackConfig, Error> {
        let track = self.track()?;
        let entry = track
            .entries
            .first()
            .ok_or_else(|| Error::Decode("a track with no sample entry".into()))?;
        let mut config = TrackConfig::new(entry.clone(), track.timescale);
        config.language.clone_from(&track.language);
        config.media_start = track
            .edits
            .iter()
            .find(|edit| edit.media_time >= 0)
            .map(|edit| edit.media_time);
        Ok(config)
    }
}

/// Hands the writer the samples of tracks, announcing where each one's bytes lie.
struct Copier {
    writer: Mp4Writer<Layout>,
    sample: Rc<Cell<Option<Span>>>,
    zeros: Vec<u8>,
}

impl Copier {
    /// Write the samples `samples` of `track`, the writer's track `index`.
    fn copy(&mut self, index: usize, track: &Track, samples: Range<usize>) -> Result<(), Error> {
        let source = track.source;
        let samples = track
            .track()?
            .samples
            .get(samples)
            .ok_or_else(|| Error::Decode("samples out of the track".into()))?;
        for sample in samples {
            if sample.size > MAX_SAMPLE {
                return Err(Error::Decode("a sample too large".into()));
            }
            let size = sample.size as usize;
            if self.zeros.len() < size {
                self.zeros.resize(size, 0);
            }
            let composition_offset = i32::try_from(sample.pts.saturating_sub(sample.dts))
                .map_err(|_| Error::Decode("a sample shown too late".into()))?;
            self.sample.set(Some(Span {
                source,
                offset: sample.offset,
                length: u64::from(sample.size),
            }));
            let data = self.zeros.get(..size).unwrap_or_default();
            let written = WriteSample {
                data,
                duration: sample.duration,
                composition_offset,
                is_sync: sample.is_sync,
            };
            self.writer
                .write_sample(index, written)
                .map_err(Error::mux)?;
            if self.sample.take().is_some() {
                return Err(Error::Encode("the writer skipped a sample".into()));
            }
        }
        Ok(())
    }
}

/// The samples of `track` that start before `ticks` of a track whose timescale is `timescale`,
/// from `first`: up to the first that starts at or after that time, in exact arithmetic.
fn before(track: &filmcraft_isobmff::Track, first: usize, ticks: i64, timescale: u32) -> usize {
    let end = i128::from(ticks) * i128::from(track.timescale);
    let rest = track.samples.get(first..).unwrap_or_default();
    first + rest.partition_point(|s| i128::from(s.dts) * i128::from(timescale) < end)
}

/// A rendition and its sound, as one MP4 file to download.
pub struct Download {
    picture: File,
    sound: Option<File>,
    pieces: Vec<Piece>,
    length: u64,
}

impl Download {
    /// Lay out the picture of the track file `picture` and the sound of `sound`, if any.
    pub fn open(picture: &Path, sound: Option<&Path>) -> Result<Download, Error> {
        let (picture_file, picture) = Track::open(picture, Source::Picture, TrackKind::Video)?;
        let sound = sound
            .map(|path| Track::open(path, Source::Sound, TrackKind::Audio))
            .transpose()?;
        let shared = Rc::new(Cell::new(None));
        let layout = Layout {
            pieces: Vec::new(),
            position: 0,
            end: 0,
            sample: Rc::clone(&shared),
        };
        let mut writer =
            Mp4Writer::new(layout, WriterOptions::new(Brand::Mp4)).map_err(Error::mux)?;
        let picture_index = writer.add_track(picture.config()?).map_err(Error::mux)?;
        let sound_index = match &sound {
            Some((_, track)) => Some(writer.add_track(track.config()?).map_err(Error::mux)?),
            None => None,
        };
        let mut copier = Copier {
            writer,
            sample: shared,
            zeros: Vec::new(),
        };
        let frames = picture.track()?;
        let mut heard = 0;
        let mut keyframes = frames.sync_samples().iter().map(|&k| k as usize).peekable();
        let mut start = 0;
        while start < frames.samples.len() {
            // from this keyframe to the next, then the sound that starts before the next one
            while keyframes.next_if(|&k| k <= start).is_some() {}
            let end = keyframes.peek().copied().unwrap_or(frames.samples.len());
            copier.copy(picture_index, &picture, start..end)?;
            if let (Some((_, sound)), Some(index)) = (&sound, sound_index) {
                let until = match frames.samples.get(end) {
                    Some(next) => before(sound.track()?, heard, next.dts, frames.timescale),
                    None => sound.track()?.samples.len(),
                };
                copier.copy(index, sound, heard..until)?;
                heard = until;
            }
            start = end;
        }
        if let (Some((_, sound)), Some(index)) = (&sound, sound_index) {
            copier.copy(index, sound, heard..sound.track()?.samples.len())?;
        }
        let layout = copier.writer.finish().map_err(Error::mux)?;
        Ok(Download {
            picture: picture_file,
            sound: sound.map(|(file, _)| file),
            pieces: layout.pieces,
            length: layout.end,
        })
    }

    /// How many bytes the file holds.
    pub fn len(&self) -> u64 {
        self.length
    }

    /// Whether the file holds no byte, which a laid-out file never does.
    pub fn is_empty(&self) -> bool {
        self.length == 0
    }

    /// Write the bytes `range` of the file to `out`.
    pub fn write_range(&self, range: Range<u64>, out: &mut impl Write) -> io::Result<()> {
        let end = range.end.min(self.length);
        let first = self
            .pieces
            .partition_point(|piece| piece.start.saturating_add(piece.len()) <= range.start);
        let mut buffer = Vec::new();
        for piece in self.pieces.iter().skip(first) {
            if piece.start >= end {
                break;
            }
            let from = range.start.saturating_sub(piece.start);
            let to = (end - piece.start).min(piece.len());
            match &piece.content {
                Content::Made(made) => {
                    let part = usize::try_from(from)
                        .ok()
                        .zip(usize::try_from(to).ok())
                        .and_then(|(from, to)| made.get(from..to))
                        .ok_or_else(|| invalid("a range out of the boxes"))?;
                    out.write_all(part)?;
                }
                Content::Copied(span) => {
                    let file = match span.source {
                        Source::Picture => &self.picture,
                        Source::Sound => self.sound.as_ref().ok_or_else(|| invalid("no sound"))?,
                    };
                    let mut at = from;
                    while at < to {
                        let length = (to - at).min(BLOCK);
                        // at most BLOCK, which fits in memory
                        buffer.resize(length as usize, 0);
                        file.read_at(span.offset.saturating_add(at), &mut buffer)?;
                        out.write_all(&buffer)?;
                        at += length;
                    }
                }
            }
        }
        Ok(())
    }
}
