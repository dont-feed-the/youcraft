//! A rendition and its sound laid out as one MP4 file to download: every sample of both track
//! files, byte for byte, with its times, in a file players open, of which any range reads alone.

use std::path::{Path, PathBuf};

use filmcraft_isobmff::{Mp4File, TrackKind};
use filmcraft_media::FrameRequest;
use youcraft_transcode::download::Download;
use youcraft_transcode::picture::Rgba;
use youcraft_transcode::synthetic::{self, Synthetic, Tone};
use youcraft_transcode::{open, plan, transcode};

/// Three seconds of 640×360 at 29.97 frames per second, with stereo sound.
const SPEC: Synthetic = Synthetic {
    width: 640,
    height: 360,
    par: (1, 1),
    fps: (30_000, 1001),
    frames: 90,
    sound: Some(Tone::stereo(440)),
    hue: 200,
};

// Helpers that unwrap are `#[cfg(test)]`, so that clippy's allowances for tests reach them.
#[cfg(test)]
fn made(name: &str, spec: &Synthetic) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("youcraft-download-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let media = dir.join("media");
    std::fs::create_dir_all(&media).unwrap();
    let input = dir.join("upload.mp4");
    synthetic::write_mp4(spec, &input).unwrap();
    let source = open(&input).unwrap();
    transcode(&source, &plan(&source).unwrap(), &media, &|_| {}).unwrap();
    dir
}

/// The whole file `download` lays out.
#[cfg(test)]
fn bytes(download: &Download) -> Vec<u8> {
    let mut out = Vec::new();
    download.write_range(0..download.len(), &mut out).unwrap();
    assert_eq!(out.len() as u64, download.len());
    out
}

/// That track `index` of `file`, read from `bytes`, holds the samples of the one track of the
/// track file `path`, byte for byte, with their times.
#[cfg(test)]
fn same_samples(file: &Mp4File, bytes: &[u8], index: usize, path: &Path) {
    let original = std::fs::read(path).unwrap();
    let source = filmcraft_isobmff::open(original.as_slice()).unwrap();
    let (got, want) = (&file.tracks[index], &source.tracks[0]);
    assert_eq!(got.kind, want.kind);
    assert_eq!(got.timescale, want.timescale);
    assert_eq!(got.entries, want.entries);
    assert_eq!(got.samples.len(), want.samples.len());
    for (i, (a, b)) in got.samples.iter().zip(&want.samples).enumerate() {
        assert_eq!(
            (a.dts, a.pts, a.duration, a.is_sync),
            (b.dts, b.pts, b.duration, b.is_sync)
        );
        assert_eq!(
            file.read_sample(bytes, index, i).unwrap(),
            source.read_sample(original.as_slice(), 0, i).unwrap(),
            "sample {i} of {:?}",
            got.kind
        );
    }
}

#[test]
fn a_download_holds_every_sample_of_its_rendition_and_its_sound() {
    let dir = made("both", &SPEC);
    let media = dir.join("media");
    let (picture, sound) = (media.join("360p.mp4"), media.join("audio.mp4"));
    let download = Download::open(&picture, Some(&sound)).unwrap();
    let all = bytes(&download);
    let file = filmcraft_isobmff::open(all.as_slice()).unwrap();
    assert!(!file.fragmented);
    assert_eq!(&all[4..8], b"ftyp");
    assert_eq!(file.tracks.len(), 2);
    same_samples(&file, &all, 0, &picture);
    same_samples(&file, &all, 1, &sound);
    // the AAC encoder's priming is still skipped
    assert_eq!(
        file.tracks[1].edits.first().map(|e| e.media_time),
        Some(1024)
    );
    // picture and sound interleave, so a player reads the file in order
    let (frames, heard) = (&file.tracks[0].samples, &file.tracks[1].samples);
    assert!(heard[0].offset < frames[frames.len() - 1].offset);
    assert!(frames[0].offset < heard[heard.len() - 1].offset);

    // and a player finds every frame in its place
    let path = dir.join("download.mp4");
    std::fs::write(&path, &all).unwrap();
    let source = open(&path).unwrap();
    for k in (0..90u32).step_by(7) {
        let time = filmcraft_time::Tick::from_rational(2 * i64::from(k) + 1, 1001, 60_000);
        let frame = source.video_frame(FrameRequest::full(time)).unwrap();
        let luma = Rgba {
            width: frame.width,
            height: frame.height,
            pixels: frame.to_rgba8(),
        }
        .to_yuv420()
        .y;
        assert_eq!(synthetic::read_code(&luma, 640, 360), k);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn any_range_of_a_download_reads_alone() {
    let dir = made("ranges", &SPEC);
    let media = dir.join("media");
    let download = Download::open(&media.join("360p.mp4"), Some(&media.join("audio.mp4"))).unwrap();
    let all = bytes(&download);
    let length = download.len();
    let ranges = [
        (0, 1),
        (3, 40),
        (length / 3, length / 3 + 300_001),
        (length / 2, length),
        (length - 1, length),
        (length, length),
        (7, length + 100),
    ];
    for (start, end) in ranges {
        let mut out = Vec::new();
        download.write_range(start..end, &mut out).unwrap();
        let end = end.min(length);
        assert_eq!(out, &all[start as usize..end as usize], "{start}..{end}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_silent_video_downloads_as_its_picture_alone() {
    let spec = Synthetic {
        sound: None,
        frames: 20,
        ..SPEC
    };
    let dir = made("silent", &spec);
    let picture = dir.join("media/360p.mp4");
    let download = Download::open(&picture, None).unwrap();
    let all = bytes(&download);
    let file = filmcraft_isobmff::open(all.as_slice()).unwrap();
    assert_eq!(file.tracks.len(), 1);
    assert_eq!(file.tracks[0].kind, TrackKind::Video);
    same_samples(&file, &all, 0, &picture);
    // a track file of the wrong kind is refused
    assert!(Download::open(&dir.join("media/360p.mp4"), Some(&picture)).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}
