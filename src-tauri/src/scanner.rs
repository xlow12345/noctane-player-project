//! Recursive audio file discovery and metadata extraction (Lofty).

use std::collections::{hash_map::DefaultHasher, BTreeSet};
use std::hash::{Hash, Hasher};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::time::Instant;

use lofty::file::{AudioFile, TaggedFileExt};
use lofty::picture::PictureType;
use lofty::probe::Probe;
use lofty::tag::{Accessor, ItemKey};
use serde::Serialize;
use walkdir::WalkDir;

use crate::db::Db;
use crate::error::AppResult;
use crate::models::NewTrack;
use crate::repo;

pub const SUPPORTED_EXTENSIONS: [&str; 7] = ["mp3", "flac", "wav", "m4a", "aac", "ogg", "opus"];
const BATCH_SIZE: usize = 50;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanProgress {
    pub processed: usize,
    pub total: usize,
    pub current_path: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanIssue {
    pub path: String,
    pub message: String,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanReport {
    /// Supported audio files found in the selected paths.
    pub found: usize,
    pub added: usize,
    /// Files that were already in the library.
    pub skipped: usize,
    /// Files that could not be imported.
    pub failed: Vec<ScanIssue>,
    /// Files imported with something missing (e.g. artwork could not be saved).
    pub warnings: Vec<ScanIssue>,
    pub duration_ms: u64,
}

fn issue(path: &Path, message: impl Into<String>) -> ScanIssue {
    ScanIssue {
        path: path.to_string_lossy().into_owned(),
        message: message.into(),
    }
}

pub fn is_supported(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| SUPPORTED_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// Canonical absolute path as a string (without the Windows `\\?\` prefix),
/// so the same file always yields the same identity.
pub fn normalize_path(path: &Path) -> String {
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let s = canonical.to_string_lossy().into_owned();
    s.strip_prefix(r"\\?\").map(str::to_owned).unwrap_or(s)
}

/// Expands files and folders into a sorted, de-duplicated list of audio files.
pub fn collect_audio_files(inputs: &[PathBuf], failed: &mut Vec<ScanIssue>) -> Vec<PathBuf> {
    let mut found = BTreeSet::new();
    for input in inputs {
        if !input.exists() {
            failed.push(issue(input, "Path does not exist"));
        } else if input.is_file() {
            if is_supported(input) {
                found.insert(normalize_path(input));
            } else {
                failed.push(issue(input, "Unsupported file format"));
            }
        } else {
            for entry in WalkDir::new(input).follow_links(false) {
                match entry {
                    Ok(e) if e.file_type().is_file() && is_supported(e.path()) => {
                        found.insert(normalize_path(e.path()));
                    }
                    Ok(_) => {}
                    Err(err) => {
                        let p = err.path().unwrap_or(input).to_path_buf();
                        failed.push(issue(&p, format!("Could not read: {err}")));
                    }
                }
            }
        }
    }
    found.into_iter().map(PathBuf::from).collect()
}

fn artwork_extension(mime: Option<&str>) -> &'static str {
    match mime {
        Some("image/png") => "png",
        Some("image/gif") => "gif",
        Some("image/webp") => "webp",
        Some("image/bmp") => "bmp",
        _ => "jpg",
    }
}

/// Saves embedded artwork under a content hash so identical covers share one file.
fn save_artwork(dir: &Path, data: &[u8], mime: Option<&str>) -> std::io::Result<String> {
    let mut h = DefaultHasher::new();
    data.hash(&mut h);
    let file = dir.join(format!(
        "{:016x}-{}.{}",
        h.finish(),
        data.len(),
        artwork_extension(mime)
    ));
    if !file.exists() {
        std::fs::create_dir_all(dir)?;
        std::fs::write(&file, data)?;
    }
    Ok(file.to_string_lossy().into_owned())
}

/// Reads one file. Missing tags are fine; an unreadable file is an error.
/// The optional second value is a non-fatal warning.
pub fn read_track(path: &Path, artwork_dir: &Path) -> Result<(NewTrack, Option<String>), String> {
    let parsed = catch_unwind(AssertUnwindSafe(|| {
        Probe::open(path)
            .map_err(|e| format!("Could not open file: {e}"))?
            .read()
            .map_err(|e| format!("Could not read audio data: {e}"))
    }))
    .map_err(|_| "Metadata reader crashed on this file".to_string())??;

    let duration_ms = parsed.properties().duration().as_millis() as u64;
    let mut track = NewTrack {
        title: path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default(),
        duration_ms,
        source: "local".into(),
        source_ref: normalize_path(path),
        ..Default::default()
    };

    let mut warning = None;
    if let Some(tag) = parsed.primary_tag().or_else(|| parsed.first_tag()) {
        if let Some(t) = tag.title().filter(|t| !t.trim().is_empty()) {
            track.title = t.into_owned();
        }
        track.artist = tag.artist().map(|s| s.into_owned());
        track.album = tag.album().map(|s| s.into_owned());
        track.album_artist = tag.get_string(&ItemKey::AlbumArtist).map(str::to_owned);
        track.track_number = tag.track();
        track.disc_number = tag.disk();
        track.genre = tag.genre().map(|s| s.into_owned());
        track.year = tag.year().and_then(|y| i32::try_from(y).ok());

        let picture = tag
            .pictures()
            .iter()
            .find(|p| p.pic_type() == PictureType::CoverFront)
            .or_else(|| tag.pictures().first());
        if let Some(p) = picture {
            match save_artwork(artwork_dir, p.data(), p.mime_type().map(|m| m.as_str())) {
                Ok(saved) => track.artwork_path = Some(saved),
                Err(e) => warning = Some(format!("Artwork could not be saved: {e}")),
            }
        }
    }
    Ok((track, warning))
}

/// Imports files and folders into the library. `on_progress` is called as files
/// are processed. Database locks are only held while writing a batch.
pub fn import_paths(
    db: &Db,
    inputs: &[PathBuf],
    artwork_dir: &Path,
    mut on_progress: impl FnMut(ScanProgress),
) -> AppResult<ScanReport> {
    let started = Instant::now();
    let mut report = ScanReport::default();

    let files = collect_audio_files(inputs, &mut report.failed);
    report.found = files.len();

    let known = db.with(|c| repo::local_source_refs(c))?;
    let (new_files, existing): (Vec<_>, Vec<_>) = files
        .into_iter()
        .partition(|f| !known.contains(&f.to_string_lossy().into_owned()));
    report.skipped = existing.len();

    let total = report.found;
    let mut processed = report.skipped;

    for batch in new_files.chunks(BATCH_SIZE) {
        let mut parsed = Vec::with_capacity(batch.len());
        for file in batch {
            match read_track(file, artwork_dir) {
                Ok((track, warning)) => {
                    if let Some(w) = warning {
                        report.warnings.push(issue(file, w));
                    }
                    parsed.push((file, track));
                }
                Err(message) => report.failed.push(issue(file, message)),
            }
            processed += 1;
            if processed % 10 == 0 || processed == total {
                on_progress(ScanProgress {
                    processed,
                    total,
                    current_path: file.to_string_lossy().into_owned(),
                });
            }
        }

        db.with(|conn| {
            let tx = conn.transaction()?;
            for (file, track) in &parsed {
                match repo::insert_track(&tx, track) {
                    Ok(true) => report.added += 1,
                    Ok(false) => report.skipped += 1,
                    Err(e) => report.failed.push(issue(file, e.to_string())),
                }
            }
            tx.commit()?;
            Ok(())
        })?;
    }

    report.duration_ms = started.elapsed().as_millis() as u64;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lofty::config::WriteOptions;
    use lofty::picture::{MimeType, Picture};
    use lofty::tag::{Tag, TagExt, TagType};
    use rusqlite::Connection;

    fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("noctane-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// One second of 8-bit mono silence at 8 kHz.
    fn wav_bytes() -> Vec<u8> {
        let data = vec![128u8; 8000];
        let mut b = Vec::new();
        b.extend(b"RIFF");
        b.extend((36 + data.len() as u32).to_le_bytes());
        b.extend(b"WAVEfmt ");
        b.extend(16u32.to_le_bytes());
        b.extend(1u16.to_le_bytes());
        b.extend(1u16.to_le_bytes());
        b.extend(8000u32.to_le_bytes());
        b.extend(8000u32.to_le_bytes());
        b.extend(1u16.to_le_bytes());
        b.extend(8u16.to_le_bytes());
        b.extend(b"data");
        b.extend((data.len() as u32).to_le_bytes());
        b.extend(data);
        b
    }

    fn test_db() -> Db {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        crate::db::migrate(&c).unwrap();
        Db::new(c)
    }

    /// About 5 seconds of silent MPEG-1 Layer III audio (128 kbps, 44.1 kHz, stereo).
    fn mp3_bytes() -> Vec<u8> {
        const FRAME_LEN: usize = 417;
        let mut frame = vec![0u8; FRAME_LEN];
        frame[..4].copy_from_slice(&[0xFF, 0xFB, 0x90, 0x00]);
        frame.repeat(200)
    }

    fn write_mp3(path: &Path, tag: Option<Tag>) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, mp3_bytes()).unwrap();
        if let Some(tag) = tag {
            tag.save_to_path(path, WriteOptions::default()).unwrap();
        }
    }

    fn id3v2(title: Option<&str>, artist: Option<&str>, album: Option<&str>) -> Tag {
        let mut tag = Tag::new(TagType::Id3v2);
        if let Some(v) = title {
            tag.set_title(v.into());
        }
        if let Some(v) = artist {
            tag.set_artist(v.into());
        }
        if let Some(v) = album {
            tag.set_album(v.into());
        }
        tag
    }

    /// Regression test for the whole import pipeline using real MP3 files in every
    /// metadata situation: complete, partial, missing, ID3v1-only, compilations and
    /// corrupt files.
    #[test]
    fn imports_mp3_files_in_every_metadata_situation() {
        let root = temp_dir("mp3");
        let music = root.join("music");
        let art = root.join("art");

        let mut first = id3v2(Some("Dawn"), Some("Aurora Test"), Some("Northern Lights"));
        first.set_track(1);
        first.set_year(2019);
        first.push_picture(Picture::new_unchecked(
            PictureType::CoverFront,
            Some(MimeType::Png),
            None,
            vec![137, 80, 78, 71, 13, 10, 26, 10, 1, 2, 3],
        ));
        write_mp3(&music.join("album").join("a.mp3"), Some(first));

        // Same artist and album with different case and spacing, no cover of its own.
        let mut second = id3v2(
            Some("Dusk"),
            Some("  aurora   TEST "),
            Some("northern lights"),
        );
        second.set_track(2);
        write_mp3(&music.join("album").join("b.mp3"), Some(second));

        write_mp3(
            &music.join("solo").join("no_album.mp3"),
            Some(id3v2(Some("Standalone"), Some("Solo Artist"), None)),
        );
        write_mp3(
            &music.join("solo").join("artist_only.mp3"),
            Some(id3v2(None, Some("Solo Artist"), None)),
        );
        write_mp3(&music.join("misc").join("untagged.mp3"), None);

        let mut v1 = Tag::new(TagType::Id3v1);
        v1.set_title("Old School".into());
        v1.set_artist("Retro Band".into());
        v1.set_album("Tape Hiss".into());
        write_mp3(&music.join("misc").join("id3v1.mp3"), Some(v1));

        let mut comp = id3v2(Some("Comp One"), Some("Artist A"), Some("Mixtape"));
        comp.insert_text(lofty::tag::ItemKey::AlbumArtist, "Various Artists".into());
        write_mp3(&music.join("comp").join("one.mp3"), Some(comp));

        std::fs::write(music.join("garbage.mp3"), b"this is not an mp3 at all").unwrap();

        let db = test_db();
        let report = import_paths(&db, &[music.clone()], &art, |_| {}).unwrap();
        assert_eq!(report.found, 8, "{report:?}");
        assert_eq!(report.added, 7, "{report:?}");
        assert_eq!(report.failed.len(), 1, "{report:?}");
        assert!(report.failed[0].path.ends_with("garbage.mp3"));

        let (tracks, artists, albums) = db
            .with(|c| {
                Ok((
                    repo::get_all_tracks(c)?,
                    repo::get_all_artists(c)?,
                    repo::get_all_albums(c)?,
                ))
            })
            .unwrap();
        let track = |title: &str| {
            tracks
                .iter()
                .find(|t| t.title == title)
                .unwrap_or_else(|| panic!("missing track {title}"))
        };

        // Metadata is read exactly as stored; the duration comes from the audio.
        let dawn = track("Dawn");
        assert_eq!(dawn.artist_name.as_deref(), Some("Aurora Test"));
        assert_eq!(dawn.album_title.as_deref(), Some("Northern Lights"));
        assert_eq!((dawn.track_number, dawn.year), (Some(1), Some(2019)));
        assert!(
            (4000..6500).contains(&dawn.duration_ms),
            "duration {}",
            dawn.duration_ms
        );
        assert!(dawn
            .artwork_path
            .as_ref()
            .is_some_and(|p| Path::new(p).exists()));

        // Case/spacing variants share one artist and album, and inherit the album cover.
        let dusk = track("Dusk");
        assert_eq!(
            (dusk.artist_id, dusk.album_id),
            (dawn.artist_id, dawn.album_id)
        );
        assert_eq!(dusk.artwork_path, dawn.artwork_path);

        // Missing metadata is never invented: only the title falls back to the file name.
        let standalone = track("Standalone");
        assert!(standalone.album_id.is_none() && standalone.artwork_path.is_none());
        let artist_only = track("artist_only");
        assert_eq!(artist_only.artist_name.as_deref(), Some("Solo Artist"));
        assert_eq!(artist_only.artist_id, standalone.artist_id);
        let untagged = track("untagged");
        assert!(untagged.artist_id.is_none() && untagged.album_id.is_none());
        assert!(untagged.duration_ms > 0);

        // ID3v1-only files are read too.
        let old = track("Old School");
        assert_eq!(old.artist_name.as_deref(), Some("Retro Band"));
        assert_eq!(old.album_title.as_deref(), Some("Tape Hiss"));

        // Compilation: the album belongs to the album artist, the track to its own artist.
        let comp = albums.iter().find(|a| a.title == "Mixtape").unwrap();
        assert_eq!(comp.artist_name.as_deref(), Some("Various Artists"));
        assert_eq!(track("Comp One").artist_name.as_deref(), Some("Artist A"));

        assert_eq!(tracks.len(), 7);
        assert_eq!(artists.len(), 5, "{artists:?}");
        assert_eq!(albums.len(), 3, "{albums:?}");

        // Importing everything again changes nothing.
        let again = import_paths(&db, &[music.clone()], &art, |_| {}).unwrap();
        assert_eq!(
            (again.added, again.skipped, again.failed.len()),
            (0, 7, 1),
            "{again:?}"
        );
        assert_eq!(db.with(|c| repo::get_all_tracks(c)).unwrap().len(), 7);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn imports_tagged_and_untagged_files_and_reports_bad_ones() {
        let root = temp_dir("scan");
        let art = root.join("art");
        let nested = root.join("music").join("nested");
        std::fs::create_dir_all(&nested).unwrap();

        // Tagged WAV with embedded cover.
        let tagged = nested.join("tagged.wav");
        std::fs::write(&tagged, wav_bytes()).unwrap();
        let mut tag = Tag::new(TagType::Id3v2);
        tag.set_title("Real Title".into());
        tag.set_artist("Real Artist".into());
        tag.set_album("Real Album".into());
        tag.set_track(7);
        tag.push_picture(Picture::new_unchecked(
            PictureType::CoverFront,
            Some(MimeType::Png),
            None,
            vec![137, 80, 78, 71, 1, 2, 3],
        ));
        tag.save_to_path(&tagged, WriteOptions::default()).unwrap();

        // Untagged WAV, an unsupported file, and a corrupt "mp3".
        std::fs::write(root.join("music").join("Plain Song.WAV"), wav_bytes()).unwrap();
        std::fs::write(root.join("music").join("notes.txt"), b"hi").unwrap();
        std::fs::write(nested.join("broken.mp3"), b"not audio at all").unwrap();

        let db = test_db();
        let inputs = vec![root.join("music")];
        let report = import_paths(&db, &inputs, &art, |_| {}).unwrap();
        assert_eq!(report.found, 3, "{report:?}");
        assert_eq!(report.added, 2, "{report:?}");
        assert_eq!(report.failed.len(), 1, "{report:?}");
        assert!(report.failed[0].path.ends_with("broken.mp3"));

        // Scanning again adds nothing and creates no duplicates.
        let again = import_paths(&db, &inputs, &art, |_| {}).unwrap();
        assert_eq!((again.added, again.skipped), (0, 2), "{again:?}");

        let tracks = db.with(|c| repo::get_all_tracks(c)).unwrap();
        assert_eq!(tracks.len(), 2);
        let real = tracks.iter().find(|t| t.title == "Real Title").unwrap();
        assert_eq!(real.artist_name.as_deref(), Some("Real Artist"));
        assert_eq!(real.album_title.as_deref(), Some("Real Album"));
        assert_eq!(real.track_number, Some(7));
        assert!(
            (real.duration_ms as i64 - 1000).abs() < 50,
            "{}",
            real.duration_ms
        );
        assert!(real
            .artwork_path
            .as_ref()
            .is_some_and(|p| Path::new(p).exists()));

        let plain = tracks.iter().find(|t| t.title == "Plain Song").unwrap();
        assert!(plain.artist_id.is_none() && plain.album_id.is_none());

        // The same file selected through a different route is still one track.
        let direct = vec![tagged.clone()];
        let third = import_paths(&db, &direct, &art, |_| {}).unwrap();
        assert_eq!(third.added, 0);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn missing_paths_are_reported() {
        let mut failed = Vec::new();
        let files = collect_audio_files(&[PathBuf::from("Z:/definitely/not/here")], &mut failed);
        assert!(files.is_empty());
        assert_eq!(failed.len(), 1);
    }

    #[test]
    fn extension_check_is_case_insensitive() {
        assert!(is_supported(Path::new("a.FLAC")));
        assert!(is_supported(Path::new("a.opus")));
        assert!(!is_supported(Path::new("a.txt")));
        assert!(!is_supported(Path::new("noext")));
    }
}
