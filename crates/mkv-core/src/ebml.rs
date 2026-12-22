//! Native EBML parser for Matroska containers.
//!
//! Reads Tracks (video, audio, subtitles), Attachments (fonts, covers), and whether Chapters
//! exist, without running a Media Tool. A truncated tail or a malformed SeekHead entry ends the
//! scan without failing. Any error (not an EBML/Matroska file, a Cluster before any SeekHead, a
//! malformed Tracks or Attachments subtree, no track found, I/O failure) makes the caller fall
//! back to `mkvmerge -J` (ADR-0006). Inside a SeekHead, Tracks or Attachments, an element that
//! ends past its parent is malformed.

use std::fs::File;
use std::io::{self, BufReader, Read, Seek};
use std::path::Path;

use crate::domain::{MkvTrack, TrackProperties};
use crate::scan::{MkvAttachment, MkvChapter, MkvmergeMetadata};

// EBML and Matroska IDs
const ID_EBML_HEADER: u32 = 0x1A45DFA3;
const ID_SEGMENT: u32 = 0x18538067;
const ID_SEEK_HEAD: u32 = 0x114D9B74;
const ID_SEEK: u32 = 0x4DBB;
const ID_SEEK_ID: u32 = 0x53AB;
const ID_SEEK_POSITION: u32 = 0x53AC;
const ID_CLUSTER: u32 = 0x1F43B675;

const ID_TRACKS: u32 = 0x1654AE6B;
const ID_TRACK_ENTRY: u32 = 0xAE;
const ID_TRACK_TYPE: u32 = 0x83;
const ID_CODEC_ID: u32 = 0x86;
const ID_LANGUAGE: u32 = 0x22B59C;
const ID_LANGUAGE_IETF: u32 = 0x22B59D;
const ID_FLAG_VISUAL_IMPAIRED: u32 = 0x55AC;
const ID_FLAG_COMMENTARY: u32 = 0x55AF;
const ID_TRACK_NAME: u32 = 0x536E;
const ID_VIDEO: u32 = 0xE0;
const ID_PIXEL_WIDTH: u32 = 0xB0;
const ID_PIXEL_HEIGHT: u32 = 0xBA;
const ID_AUDIO: u32 = 0xE1;
const ID_CHANNELS: u32 = 0x9F;

const ID_ATTACHMENTS: u32 = 0x1941A469;
const ID_ATTACHED_FILE: u32 = 0x61A7;
const ID_FILE_NAME: u32 = 0x466E;
const ID_FILE_MIME: u32 = 0x4660;
const ID_FILE_DATA: u32 = 0x465C;

const ID_CHAPTERS: u32 = 0x1043A770;

const MAX_STRING_LEN: u64 = 1024 * 1024;

fn invalid_data(msg: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg)
}

/// Seeks with `BufReader::seek_relative` and tracks the stream position directly.
struct EbmlReader<R> {
    inner: BufReader<R>,
    pos: u64,
}

impl<R: Read + Seek> EbmlReader<R> {
    fn new(reader: R) -> Self {
        Self {
            inner: BufReader::new(reader),
            pos: 0,
        }
    }

    fn pos(&self) -> u64 {
        self.pos
    }

    fn skip(&mut self, len: u64) -> io::Result<()> {
        let target = self.element_end(len)?;
        self.seek_to(target)
    }

    fn seek_to(&mut self, target: u64) -> io::Result<()> {
        let target_i64 = i64::try_from(target).map_err(|_| invalid_data("EBML overflow"))?;
        let pos_i64 = i64::try_from(self.pos).map_err(|_| invalid_data("EBML overflow"))?;
        self.inner.seek_relative(target_i64 - pos_i64)?;
        self.pos = target;
        Ok(())
    }

    fn element_end(&self, len: u64) -> io::Result<u64> {
        self.pos
            .checked_add(len)
            .ok_or_else(|| invalid_data("EBML overflow"))
    }
}

impl<R: Read> Read for EbmlReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.pos = self
            .pos
            .checked_add(n as u64)
            .ok_or_else(|| invalid_data("EBML overflow"))?;
        Ok(n)
    }
}

/// Reads an EBML Element ID as a raw u32.
fn read_element_id<R: Read>(reader: &mut R) -> io::Result<u32> {
    let mut first_byte = [0u8; 1];
    reader.read_exact(&mut first_byte)?;
    let b = first_byte[0];
    if b == 0 {
        return Err(invalid_data("Invalid zero EBML ID"));
    }

    let len = b.leading_zeros() as usize + 1;
    if len > 4 {
        return Err(invalid_data("EBML ID too large (> 4 bytes)"));
    }

    let mut id = b as u32;
    if len > 1 {
        let mut rem = [0u8; 3];
        reader.read_exact(&mut rem[..len - 1])?;
        for &next in &rem[..len - 1] {
            id = (id << 8) | (next as u32);
        }
    }
    Ok(id)
}

/// Reads an EBML Variable Size Integer (VINT) representing length.
fn read_vint_length<R: Read>(reader: &mut R) -> io::Result<u64> {
    let mut first_byte = [0u8; 1];
    reader.read_exact(&mut first_byte)?;
    let b = first_byte[0];
    if b == 0 {
        return Err(invalid_data("Invalid zero VINT length"));
    }

    let len = b.leading_zeros() as usize + 1;
    let mask = if len == 8 { 0 } else { 0xFF >> len };
    let mut value = (b & mask) as u64;
    if len > 1 {
        let mut rem = [0u8; 7];
        reader.read_exact(&mut rem[..len - 1])?;
        for &next in &rem[..len - 1] {
            value = (value << 8) | (next as u64);
        }
    }
    let unknown_mask = if len == 8 {
        0x00FF_FFFF_FFFF_FFFF
    } else {
        (1u64 << (7 * len)) - 1
    };
    if value == unknown_mask {
        return Err(invalid_data("Unknown EBML element length"));
    }
    Ok(value)
}

/// Reads the header of a child of the element ending at `parent_end`: its ID, length and end.
/// A child that ends past its parent is malformed: the parent's loop would read the elements
/// after the parent as children, then read them again once it returns, which makes overlapping
/// elements quadratic (#181).
fn read_child_header<R: Read + Seek>(
    reader: &mut EbmlReader<R>,
    parent_end: u64,
) -> io::Result<(u32, u64, u64)> {
    let id = read_element_id(reader)?;
    let len = read_vint_length(reader)?;
    let end = reader.element_end(len)?;
    if end > parent_end {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("EBML element {id:#X} overruns its parent"),
        ));
    }
    Ok((id, len, end))
}

fn read_uint<R: Read>(reader: &mut R, size: u64) -> io::Result<u64> {
    if size > 8 {
        return Err(invalid_data("Uint size > 8"));
    }
    let mut buf = [0u8; 8];
    let len = size as usize;
    reader.read_exact(&mut buf[..len])?;
    let mut val = 0u64;
    for &b in &buf[..len] {
        val = (val << 8) | (b as u64);
    }
    Ok(val)
}

fn read_string<R: Read>(reader: &mut R, size: u64) -> io::Result<String> {
    if size > MAX_STRING_LEN {
        return Err(invalid_data("String too long (> 1MB)"));
    }
    let mut buf = vec![0u8; size as usize];
    reader.read_exact(&mut buf)?;
    while buf.last() == Some(&0) {
        buf.pop();
    }
    Ok(String::from_utf8(buf)
        .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned()))
}

/// Native EBML probe for Matroska files. Returns `Err` when the file is not Matroska, a
/// Cluster precedes any SeekHead, a Tracks or Attachments subtree is malformed, no track is
/// found, or I/O fails; `probe_video` then falls back to `mkvmerge -J`. A truncated tail or a
/// malformed SeekHead entry ends the scan without failing. Inside a SeekHead, Tracks or
/// Attachments, an element that ends past its parent is malformed.
pub fn probe_ebml_native(path: &Path) -> Result<MkvmergeMetadata, String> {
    probe(path).map_err(|e| e.to_string())
}

/// Top-level element positions a SeekHead points at, relative to the Segment payload.
#[derive(Default)]
struct SeekTargets {
    tracks: Option<u64>,
    attachments: Option<u64>,
    chapters: bool,
}

fn probe(path: &Path) -> io::Result<MkvmergeMetadata> {
    let mut reader = EbmlReader::new(File::open(path)?);

    if read_element_id(&mut reader)? != ID_EBML_HEADER {
        return Err(invalid_data("Not an EBML file"));
    }
    let ebml_len = read_vint_length(&mut reader)?;
    reader.skip(ebml_len)?;

    if read_element_id(&mut reader)? != ID_SEGMENT {
        return Err(invalid_data("Segment element not found after EBML header"));
    }
    let _segment_len = read_vint_length(&mut reader)?;
    let segment_data_start = reader.pos();

    let mut tracks = Vec::new();
    let mut attachments = Vec::new();
    let mut has_chapters = false;
    let mut seek_targets = SeekTargets::default();
    let mut has_seek_head = false;

    // Scan top-level elements up to the first Cluster.
    loop {
        let elem_id = match read_element_id(&mut reader) {
            Ok(id) => id,
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(e),
        };
        let elem_len = match read_vint_length(&mut reader) {
            Ok(len) => len,
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(e),
        };

        match elem_id {
            ID_SEEK_HEAD => {
                has_seek_head = true;
                let end = reader.element_end(elem_len)?;
                read_seek_head(&mut reader, end, &mut seek_targets)?;
                reader.seek_to(end)?;
            }
            ID_TRACKS => {
                let end = reader.element_end(elem_len)?;
                parse_tracks_block(&mut reader, elem_len, &mut tracks)?;
                reader.seek_to(end)?;
            }
            ID_ATTACHMENTS => {
                let end = reader.element_end(elem_len)?;
                parse_attachments_block(&mut reader, elem_len, &mut attachments)?;
                reader.seek_to(end)?;
            }
            ID_CHAPTERS => {
                has_chapters = true;
                if reader.skip(elem_len).is_err() {
                    break;
                }
            }
            ID_CLUSTER => {
                // Anything after the clusters is reachable only through a SeekHead.
                if !has_seek_head {
                    return Err(invalid_data(
                        "No SeekHead before clusters, falling back to mkvmerge -J",
                    ));
                }
                break;
            }
            _ => {
                if reader.skip(elem_len).is_err() {
                    break;
                }
            }
        }
    }

    if tracks.is_empty() {
        if let Some(pos) = seek_targets.tracks {
            let (id, len) = element_at(&mut reader, segment_data_start, pos)?;
            if id == ID_TRACKS {
                parse_tracks_block(&mut reader, len, &mut tracks)?;
            }
        }
    }

    if attachments.is_empty() {
        if let Some(pos) = seek_targets.attachments {
            let (id, len) = element_at(&mut reader, segment_data_start, pos)?;
            if id == ID_ATTACHMENTS {
                parse_attachments_block(&mut reader, len, &mut attachments)?;
            }
        }
    }

    if tracks.is_empty() {
        return Err(invalid_data("No tracks discovered via native EBML probe"));
    }

    let chapters = if has_chapters || seek_targets.chapters {
        vec![MkvChapter {
            num_entries: Some(1),
        }]
    } else {
        Vec::new()
    };

    Ok(MkvmergeMetadata {
        tracks,
        attachments,
        chapters,
    })
}

/// Records the SeekHead's Tracks and Attachments positions and whether it lists Chapters.
/// A malformed entry ends the scan early instead of failing the probe.
fn read_seek_head<R: Read + Seek>(
    reader: &mut EbmlReader<R>,
    end: u64,
    targets: &mut SeekTargets,
) -> io::Result<()> {
    while reader.pos() < end {
        // An entry past the SeekHead is malformed too: it would walk the top-level elements
        // after the SeekHead, which the caller then reads again (#181).
        let Ok((entry_id, _, entry_end)) = read_child_header(reader, end) else {
            break;
        };
        if entry_id != ID_SEEK {
            if reader.seek_to(entry_end).is_err() {
                break;
            }
            continue;
        }

        let mut target_id: Option<u32> = None;
        let mut target_pos: Option<u64> = None;
        while reader.pos() < entry_end {
            let Ok((child, child_len, child_end)) = read_child_header(reader, entry_end) else {
                break;
            };
            match child {
                ID_SEEK_ID => target_id = read_element_id(reader).ok(),
                ID_SEEK_POSITION => target_pos = read_uint(reader, child_len).ok(),
                _ => {}
            }
            if reader.seek_to(child_end).is_err() {
                break;
            }
        }
        if let (Some(id), Some(pos)) = (target_id, target_pos) {
            match id {
                ID_TRACKS => targets.tracks = Some(pos),
                ID_ATTACHMENTS => targets.attachments = Some(pos),
                ID_CHAPTERS => targets.chapters = true,
                _ => {}
            }
        }
        if reader.seek_to(entry_end).is_err() {
            break;
        }
    }
    Ok(())
}

/// Seeks to the element `pos` bytes into the Segment payload and reads its header.
fn element_at<R: Read + Seek>(
    reader: &mut EbmlReader<R>,
    segment_data_start: u64,
    pos: u64,
) -> io::Result<(u32, u64)> {
    let target = segment_data_start
        .checked_add(pos)
        .ok_or_else(|| invalid_data("EBML overflow"))?;
    reader.seek_to(target)?;
    Ok((read_element_id(reader)?, read_vint_length(reader)?))
}

/// Appends each TrackEntry, numbered sequentially from `tracks.len()` as mkvmerge does.
fn parse_tracks_block<R: Read + Seek>(
    reader: &mut EbmlReader<R>,
    len: u64,
    tracks: &mut Vec<MkvTrack>,
) -> io::Result<()> {
    let end = reader.element_end(len)?;
    let mut track_idx = tracks.len() as u32;
    while reader.pos() < end {
        let (entry_id, entry_len, entry_end) = read_child_header(reader, end)?;
        if entry_id == ID_TRACK_ENTRY {
            let mut track = parse_track_entry(reader, entry_len)?;
            track.id = Some(track_idx);
            track_idx += 1;
            tracks.push(track);
        }
        reader.seek_to(entry_end)?;
    }
    Ok(())
}

/// Appends each AttachedFile, numbered sequentially from 1 as mkvmerge does.
fn parse_attachments_block<R: Read + Seek>(
    reader: &mut EbmlReader<R>,
    len: u64,
    attachments: &mut Vec<MkvAttachment>,
) -> io::Result<()> {
    let end = reader.element_end(len)?;
    let mut att_id = (attachments.len() + 1) as u32;
    while reader.pos() < end {
        let (file_id, file_len, entry_end) = read_child_header(reader, end)?;
        if file_id == ID_ATTACHED_FILE {
            let mut att = parse_attached_file(reader, file_len)?;
            att.id = Some(att_id);
            att_id += 1;
            attachments.push(att);
        }
        reader.seek_to(entry_end)?;
    }
    Ok(())
}

/// Parses one TrackEntry. The returned track has no `id`; the caller numbers it.
fn parse_track_entry<R: Read + Seek>(reader: &mut EbmlReader<R>, len: u64) -> io::Result<MkvTrack> {
    let end = reader.element_end(len)?;

    let mut track_type_num: Option<u64> = None;
    let mut codec_id: Option<String> = None;
    let mut language: Option<String> = None;
    let mut language_ietf: Option<String> = None;
    let mut flag_commentary = false;
    let mut flag_visual_impaired = false;
    let mut track_name: Option<String> = None;
    let mut pixel_width: Option<u32> = None;
    let mut pixel_height: Option<u32> = None;
    let mut channels: Option<u32> = None;

    while reader.pos() < end {
        let (child_id, child_len, child_end) = read_child_header(reader, end)?;

        match child_id {
            ID_TRACK_TYPE => {
                track_type_num = Some(read_uint(reader, child_len)?);
            }
            ID_CODEC_ID => {
                codec_id = Some(read_string(reader, child_len)?);
            }
            ID_LANGUAGE => {
                language = Some(read_string(reader, child_len)?);
            }
            ID_LANGUAGE_IETF => {
                language_ietf = Some(read_string(reader, child_len)?);
            }
            ID_FLAG_COMMENTARY => flag_commentary = read_uint(reader, child_len)? != 0,
            ID_FLAG_VISUAL_IMPAIRED => flag_visual_impaired = read_uint(reader, child_len)? != 0,
            ID_TRACK_NAME => {
                track_name = Some(read_string(reader, child_len)?);
            }
            ID_VIDEO => {
                while reader.pos() < child_end {
                    let (vid_child, vid_len, vid_end) = read_child_header(reader, child_end)?;
                    match vid_child {
                        ID_PIXEL_WIDTH => {
                            pixel_width = Some(read_uint(reader, vid_len)? as u32);
                        }
                        ID_PIXEL_HEIGHT => {
                            pixel_height = Some(read_uint(reader, vid_len)? as u32);
                        }
                        _ => {
                            reader.seek_to(vid_end)?;
                        }
                    }
                }
            }
            ID_AUDIO => {
                let mut explicit_channels: Option<u32> = None;
                while reader.pos() < child_end {
                    let (aud_child, aud_len, aud_end) = read_child_header(reader, child_end)?;
                    match aud_child {
                        ID_CHANNELS => {
                            explicit_channels = Some(read_uint(reader, aud_len)? as u32);
                        }
                        _ => {
                            reader.seek_to(aud_end)?;
                        }
                    }
                }
                // Matroska spec RFC 9559 §21.1: Channels defaults to 1 when omitted.
                channels = Some(explicit_channels.unwrap_or(1));
            }
            _ => {
                reader.seek_to(child_end)?;
            }
        }
    }

    let track_type = match track_type_num {
        Some(1) => "video",
        Some(2) => "audio",
        Some(17) => "subtitles",
        _ => "unknown",
    }
    .to_string();

    let pixel_dimensions = match (pixel_width, pixel_height) {
        (Some(w), Some(h)) => Some(format!("{w}x{h}")),
        _ => None,
    };

    let properties = TrackProperties {
        codec_id: codec_id.clone(),
        language,
        language_ietf,
        flag_commentary,
        flag_visual_impaired,
        track_name,
        audio_channels: channels,
        pixel_dimensions,
    };

    Ok(MkvTrack {
        id: None,
        track_type,
        codec: codec_id,
        properties,
    })
}

fn parse_attached_file<R: Read + Seek>(
    reader: &mut EbmlReader<R>,
    len: u64,
) -> io::Result<MkvAttachment> {
    let end = reader.element_end(len)?;

    let mut file_name: Option<String> = None;
    let mut content_type: Option<String> = None;
    let mut size: Option<u64> = None;

    while reader.pos() < end {
        let (child_id, child_len, child_end) = read_child_header(reader, end)?;

        match child_id {
            ID_FILE_NAME => {
                file_name = Some(read_string(reader, child_len)?);
            }
            ID_FILE_MIME => {
                content_type = Some(read_string(reader, child_len)?);
            }
            ID_FILE_DATA => {
                size = Some(child_len);
                reader.seek_to(child_end)?;
            }
            _ => {
                reader.seek_to(child_end)?;
            }
        }
    }

    Ok(MkvAttachment {
        id: None,
        file_name,
        content_type,
        size,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn parse(buf: &[u8]) -> MkvTrack {
        let mut reader = EbmlReader::new(Cursor::new(buf));
        parse_track_entry(&mut reader, buf.len() as u64).unwrap()
    }

    fn make_track_buf(lang: Option<&str>, lang_ietf: Option<&str>) -> Vec<u8> {
        // TrackType = 17 (subtitles)
        let mut buf = vec![0x83, 0x81, 17];
        if let Some(l) = lang {
            buf.extend_from_slice(&[0x22, 0xB5, 0x9C]);
            buf.push(0x80 | (l.len() as u8));
            buf.extend_from_slice(l.as_bytes());
        }
        if let Some(li) = lang_ietf {
            buf.extend_from_slice(&[0x22, 0xB5, 0x9D]);
            buf.push(0x80 | (li.len() as u8));
            buf.extend_from_slice(li.as_bytes());
        }
        buf
    }

    #[test]
    fn test_track_language_priority() {
        let cases = [
            (Some("jpn"), Some("en-US"), "en-US"),
            (Some("eng"), Some("und"), "und"),
            (Some("jpn"), Some(""), "jpn"),
            (None, Some("id-ID"), "id-ID"),
            (None, Some("ja"), "ja"),
            (Some("ind"), None, "ind"),
            (None, None, "und"),
        ];
        for (lang, lang_ietf, expected) in cases {
            let track = parse(&make_track_buf(lang, lang_ietf));
            assert_eq!(
                track.properties.language(),
                expected,
                "Language={lang:?} LanguageIETF={lang_ietf:?}"
            );
        }
    }

    fn make_audio_track_buf(audio_block: &[u8]) -> Vec<u8> {
        // TrackType = 2 (audio)
        let mut buf = vec![0x83, 0x81, 0x02];
        buf.extend_from_slice(audio_block);
        buf
    }

    #[test]
    fn audio_description_and_commentary_flags_are_distinct() {
        let described = parse(&make_audio_track_buf(&[0x55, 0xAC, 0x81, 1]));
        assert!(described.properties.flag_visual_impaired);
        assert!(!described.properties.flag_commentary);
        let commentary = parse(&make_audio_track_buf(&[0x55, 0xAF, 0x81, 1]));
        assert!(commentary.properties.flag_commentary);
        assert!(!commentary.properties.flag_visual_impaired);
    }

    #[test]
    fn test_audio_channels_spec_default() {
        // Audio (0xE1) with length 0: Channels omitted, defaults to 1 per RFC 9559 §21.1.
        let mono = parse(&make_audio_track_buf(&[0xE1, 0x80]));
        assert_eq!(mono.properties.audio_channels, Some(1));

        // Audio (0xE1) len 3 containing Channels (0x9F) len 1 = 2.
        let stereo = parse(&make_audio_track_buf(&[0xE1, 0x83, 0x9F, 0x81, 0x02]));
        assert_eq!(stereo.properties.audio_channels, Some(2));

        // No Audio element at all.
        let subtitle = parse(&make_track_buf(None, None));
        assert_eq!(subtitle.properties.audio_channels, None);
    }
}
