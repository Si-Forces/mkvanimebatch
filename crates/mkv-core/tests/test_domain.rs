use mkv_core::domain::{
    detect_sub_lang, is_dialogue_track, natural_sort_key, output_stem, parse_episode, promote_file,
    resolve_output_dir, safe_filename, score_subtitle_category, season_is_exact, seasons_match,
    select_audio_track, select_best_subtitle_track, unique_file_token, AudioTrack, EpisodeInfo,
    EpisodeType, ItemOutcome, MkvTrack, TrackProperties,
};
use std::collections::HashSet;
use std::path::Path;
use tempfile::tempdir;

fn track(id: u32, lang: &str, codec: &str, name: &str) -> MkvTrack {
    MkvTrack {
        id: Some(id),
        track_type: "subtitles".to_string(),
        codec: None,
        properties: TrackProperties {
            codec_id: Some(codec.to_string()),
            language: Some(lang.to_string()),
            track_name: Some(name.to_string()),
            ..Default::default()
        },
    }
}

fn non_sub_track(id: u32, lang: &str) -> MkvTrack {
    MkvTrack {
        id: Some(id),
        track_type: "audio".to_string(),
        codec: None,
        properties: TrackProperties {
            language: Some(lang.to_string()),
            ..Default::default()
        },
    }
}

fn audio(lang: &str, channels: u32, name: &str, pos: u32, codec: &str) -> AudioTrack {
    AudioTrack {
        id: pos,
        pos,
        audio_idx: (pos - 1) as usize,
        lang: lang.to_string(),
        channels,
        name: name.to_string(),
        codec: codec.to_string(),
    }
}

// ─── EPISODE PARSER TESTS ────────────────────────────────────────────────────

#[test]
fn test_parse_episode_cases() {
    let cases = [
        // Dash-separated numbers
        ("[Group] Show - 01 [1080p]", ("", "E", "01")),
        ("Show - 12", ("", "E", "12")),
        ("Show - 100", ("", "E", "100")),
        ("Show  -  05", ("", "E", "05")),
        ("Show - 5", ("", "E", "05")),
        ("Show - 12 END", ("", "E", "12")),
        ("Show_-_01", ("", "E", "01")),
        // SxxExx
        ("Show S02E10", ("2", "E", "10")),
        ("Show S01E03", ("1", "E", "03")),
        ("Show S03E125", ("3", "E", "125")),
        ("Show S01E05v2", ("1", "E", "05")),
        // Bracketed, parenthesized, and keyword numbers
        ("Show [07] [720p]", ("", "E", "07")),
        ("Show (13)", ("", "E", "13")),
        ("Show EP03", ("", "E", "03")),
        ("Show Episode 07", ("", "E", "07")),
        // Decimal episodes
        ("Show - 12.5", ("", "E", "12.5")),
        ("Show - 12.5.mkv", ("", "E", "12.5")),
        ("Show - 0.5.mkv", ("", "E", "00.5")),
        // OVA / Special
        ("Show OVA 3", ("", "OVA", "03")),
        ("Show OVA3", ("", "OVA", "03")),
        ("Show OAD 01", ("", "OVA", "01")),
        ("Show SP01", ("", "SP", "01")),
        ("Show Special 02", ("", "SP", "02")),
        // An explicit SxxExx/SxxPxx beats a type qualifier in the episode title
        (
            "Show - S01E07 v2 - Special Service [BD][1080p]",
            ("1", "E", "07"),
        ),
        ("Show - S01E05 - The OVA Club", ("1", "E", "05")),
        ("Show - S02P03 - SP Unit", ("2", "P", "03")),
        // Subtitle offset suffixes are ignored
        ("Show - 01.[+5s]", ("", "E", "01")),
        ("Show - 02.[-3s]", ("", "E", "02")),
        ("Show - 03.[+1.5s]", ("", "E", "03")),
        ("Show - 04.[-0.25s]", ("", "E", "04")),
        // Release years are not episode numbers
        ("Frieren - 2023 - 05", ("", "E", "05")),
        ("One Piece - 1999 - 12", ("", "E", "12")),
        ("Demon Lord 2099 - 01", ("", "E", "01")),
        ("Demon Lord 2099 - 2024 - 01", ("", "E", "01")),
        ("Show - 1234", ("", "E", "1234")),
        ("Show - 2150", ("", "E", "2150")),
        ("Show - EP2023", ("", "E", "2023")),
        // Real-world release names
        ("[Group] 葬送のフリーレン - 05 [1080p].mkv", ("", "E", "05")),
        ("【推しの子】 第01話 (1080p).mkv", ("", "E", "01")),
        ("SPY×FAMILY - 12 [1080p].mkv", ("", "E", "12")),
        ("[Group] Show - 01-02 [1080p].mkv", ("", "E", "01")),
        ("Show S01E01-E02.mkv", ("1", "E", "01")),
        ("One Piece - 1089 [1080p].mkv", ("", "E", "1089")),
        ("Detective Conan - 1100.mkv", ("", "E", "1100")),
        ("Mob Psycho 100 II - 03.mkv", ("", "E", "03")),
        ("Show 4k 60fps - 02.mkv", ("", "E", "02")),
    ];

    assert_parses(&cases);
}

fn assert_parses(cases: &[(&str, (&str, &str, &str))]) {
    for &(filename, (season, ep_type, ep)) in cases {
        assert_eq!(
            parse_episode(filename),
            Some(EpisodeInfo::new(season, ep_type, ep)),
            "Failed on filename: {filename}"
        );
    }
}

#[test]
fn test_parse_episode_marker_before_qualifier_is_an_episode() {
    assert_parses(&[
        // A qualifier with no marker or glued number after it is a word in the episode title
        (
            "[SubsPlease] Show - 07 - Special Service [1080p]",
            ("", "E", "07"),
        ),
        ("Show - 07 - The OVA Club", ("", "E", "07")),
        ("Show - 01 [OVA]", ("", "E", "01")),
        // Technical tokens, ordinals, and years after a title qualifier are not its episode number
        ("Show - 07 - Special 1080p", ("", "E", "07")),
        ("Show - 07 - Special 2nd", ("", "E", "07")),
        ("Show - 07 - OVA 2024", ("", "E", "07")),
        ("Show - 07 - Special 5.1", ("", "E", "07")),
        // A qualifier before any marker, or with none, still types the episode
        ("Show OVA - 03", ("", "OVA", "03")),
        ("Show - OVA", ("", "OVA", "00")),
        ("Mob Psycho 100 OVA - 01", ("", "OVA", "01")),
        ("Show OVA 2024", ("", "OVA", "00")),
        ("Show OVA 2024 - 01", ("", "OVA", "01")),
        // OVA still beats Special, but only a qualifier with its own number or marker, or with no
        // marker at all, counts
        ("Show Special OVA - 03", ("", "OVA", "03")),
        ("Show SP - 03 - OVA Club", ("", "SP", "03")),
        // The bare-number fallback is not a marker
        ("Show 07 Special Service", ("", "SP", "00")),
        // Not only a dash marker: any marker before a bare qualifier makes an episode
        ("Show [03] OVA", ("", "E", "03")),
        ("Show EP03 OVA", ("", "E", "03")),
        ("Show 第03話 OVA", ("", "E", "03")),
        // A marker word's own number is the episode, not a later dash marker's
        ("Show Ep 5 Title - 01", ("", "E", "05")),
        ("Show OVA 2 Part - 01", ("", "OVA", "02")),
        ("Show Sp 2 Title - 01", ("", "SP", "02")),
        // A qualifier followed immediately by its own episode number counts even after an earlier
        // marker
        ("Show - 07 - OVA 01", ("", "OVA", "01")),
        ("Show - 07 - Special 2 Part", ("", "SP", "02")),
    ]);
}

#[test]
fn test_parse_episode_qualifier_followed_by_a_marker_or_number_counts() {
    assert_parses(&[
        // Marker after the qualifier
        ("Show - 2nd Season OVA - 01", ("", "OVA", "01")),
        ("Gundam - 08th MS Team OVA - 01", ("", "OVA", "01")),
        ("Show (2) OVA - 01", ("", "OVA", "01")),
        ("Show 第2期 OVA - 01", ("", "OVA", "01")),
        ("[5.1] Show OVA - 01", ("", "OVA", "01")),
        // A marker that starts right where the qualifier ends follows it
        ("Show OVA-01", ("", "OVA", "01")),
        ("Show (2) OVA-01", ("", "OVA", "01")),
        ("Show OVA[03]", ("", "OVA", "03")),
        ("Show Special-01", ("", "SP", "01")),
        ("Show SP[03]", ("", "SP", "03")),
        // Bare glued number after the qualifier, preceded by false or title markers (#210)
        ("Final Fantasy X-2 OVA 01", ("", "OVA", "01")),
        ("Show 第2期 OVA 01", ("", "OVA", "01")),
        ("Gundam - 08th MS Team OVA 01", ("", "OVA", "01")),
        ("Show - 2nd Season OVA 01", ("", "OVA", "01")),
        ("Show - 2 OVA 01", ("", "OVA", "01")),
        ("Show (2) OVA 01", ("", "OVA", "01")),
        ("Show [2] OVA 01", ("", "OVA", "01")),
        ("[5.1] Show OVA 01", ("", "OVA", "01")),
        // Same shapes with Special, Specials, SP, OAD and ONA
        ("Final Fantasy X-2 Special 01", ("", "SP", "01")),
        ("Show 第2期 Specials 01", ("", "SP", "01")),
        ("Gundam - 08th MS Team SP 01", ("", "SP", "01")),
        ("Show - 2nd Season OAD 01", ("", "OVA", "01")),
        ("Show - 2 ONA 01", ("", "OVA", "01")),
        ("Show (2) SP 01", ("", "SP", "01")),
        ("Show [2] Special 01", ("", "SP", "01")),
        ("[5.1] Show OAD 01", ("", "OVA", "01")),
    ]);
}

#[test]
fn test_parse_episode_rejects_false_audio_ordinal_hyphen_and_cjk_markers() {
    assert_parses(&[
        // Audio-channel layouts in standalone brackets are not episode markers
        ("[1.0] Show - 01", ("", "E", "01")),
        ("[5.1] Show - 01", ("", "E", "01")),
        ("(2.0) Show - 01", ("", "E", "01")),
        ("[7.1] Show - 01", ("", "E", "01")),
        // Non-channel decimals in brackets and explicit dash decimals still parse
        ("Show [12.5]", ("", "E", "12.5")),
        ("Show - 5.1", ("", "E", "05.1")),
        ("Show [04.1]", ("", "E", "04.1")),
        // An audio-layout number outside a dash marker is not an episode, even after a qualifier
        ("Show OVA 2.1", ("", "OVA", "00")),
        // Ordinals and units after a dash are not episode markers
        ("Show - 2nd Season - 05", ("", "E", "05")),
        ("Show - 1st Season - 03", ("", "E", "03")),
        ("Show - 3rd Season - 03", ("", "E", "03")),
        ("Gundam - 08th MS Team - 05", ("", "E", "05")),
        ("Show - 60fps - 03", ("", "E", "03")),
        ("Show.01.10bit.mkv", ("", "E", "01")),
        // A hyphenated title token loses to a spaced dash, and non-episode CJK counters are not
        // episode markers
        ("Final Fantasy X-2 - 05", ("", "E", "05")),
        ("Show 第2期 - 05", ("", "E", "05")),
        ("Show 第1巻 - 03", ("", "E", "03")),
        ("Show 第2季 - 05", ("", "E", "05")),
        ("Show 第 2 期 - 05", ("", "E", "05")),
        ("Show 05 第 2 期", ("", "E", "05")),
        ("Show 05 推しの子第 2 期", ("", "E", "05")),
        ("Show 05 第 2 期の物語", ("", "E", "05")),
        ("Show 第 2 季第 5 話", ("", "E", "05")),
        ("Show 第 3 部 05", ("", "E", "05")),
        // A title word that starts with a counter character is not a counter
        ("Show 第07 季節のはじまり", ("", "E", "07")),
        ("Show 第07 期待と不安", ("", "E", "07")),
        ("Show 第07 巻き戻し", ("", "E", "07")),
        ("Show 第 3 巻 05", ("", "E", "05")),
        ("Show 第12巻 - 03", ("", "E", "03")),
        ("Show 第07 部活を始めよう", ("", "E", "07")),
        // Other CJK episode counters, and none, still mark the episode
        ("[Group] Show 第01话 [1080P]", ("", "E", "01")),
        ("Show 第01集", ("", "E", "01")),
        ("Show 第12回", ("", "E", "12")),
        ("Show 第01", ("", "E", "01")),
        // A dash glued to the word before it is a marker below the others, so it still beats a
        // title number and a later bare qualifier
        ("[Group] Show-01 [1080p]", ("", "E", "01")),
        ("葬送のフリーレン-05", ("", "E", "05")),
        ("葬送のフリーレン\u{2013}05", ("", "E", "05")),
        ("[Group] One Piece-1089 [1080p]", ("", "E", "1089")),
        ("Mob Psycho 100-05", ("", "E", "05")),
        ("Final Fantasy X-2 OVA", ("", "E", "02")),
        ("Show-07 - Special Service", ("", "E", "07")),
        // ...but a strict marker anywhere outranks it, even a duplicate-file suffix
        ("Show-07 (1)", ("", "E", "01")),
        ("Show-12ENDv2", ("", "E", "12")),
        // A multi-digit revision suffix keeps the marker
        ("Show - 05v10", ("", "E", "05")),
        ("Show - 05v100", ("", "E", "05")),
        ("Show-05v10", ("", "E", "05")),
        ("Show 05v10", ("", "E", "05")),
        ("Show 05v100", ("", "E", "05")),
        ("Show OVA 01v100", ("", "OVA", "01")),
        ("[Group] Show- 1089 [1080p]", ("", "E", "1089")),
        ("Show SP-03 - The OVA Club", ("", "SP", "03")),
        ("Show SP- 03 - The OVA Club", ("", "SP", "03")),
        ("Show Special-03 - The OVA Club", ("", "SP", "03")),
        ("Show OVA Bonus-01", ("", "OVA", "01")),
        ("Show - 07 - OVA 01v2", ("", "OVA", "01")),
    ]);
}

#[test]
fn test_parse_episode_lone_digit_after_marker_word_is_not_a_season() {
    assert_parses(&[
        ("Show Ep 5 Title", ("", "E", "05")),
        ("Show ep 5 Title", ("", "E", "05")),
        ("Show Episode 7 Title", ("", "E", "07")),
        ("Show OVA 3.eng", ("", "OVA", "03")),
        ("Show Special 2.ind", ("", "SP", "02")),
        ("Show OAD 3.eng", ("", "OVA", "03")),
        ("Show ONA 3.eng", ("", "OVA", "03")),
        ("Show Specials 2.ind", ("", "SP", "02")),
        ("Show SP 2.ind", ("", "SP", "02")),
        // A lone-digit season still parses, and its removal never glues the neighbours
        ("Show 2 OVA 01", ("2", "OVA", "01")),
        ("Show 2 Part - 01", ("2", "E", "01")),
        // Only the whole word counts: "Nova" is not "OVA"
        ("Nova 2 Part - 01", ("2", "E", "01")),
        // A two-digit number is never a lone-digit season
        ("Show OVA 03.eng", ("", "OVA", "03")),
        // Nor is a spaced bit depth
        ("Show 05 [FLAC 8 bit]", ("", "E", "05")),
        // A lone-digit season before a bare qualifier leaves it with no number
        ("Show 2 OVA", ("2", "OVA", "00")),
    ]);
}

#[test]
fn test_parse_episode_fallback_skips_audio_and_codec_tags() {
    assert_parses(&[
        ("Show 01 [AAC 2.0]", ("", "E", "01")),
        ("Show 01 [FLAC 5.1]", ("", "E", "01")),
        ("Show 01 (FLAC 5.1)", ("", "E", "01")),
        // Bracketed episodes survive trailing audio tags
        ("[Group] Show [BD 05]", ("", "E", "05")),
        ("[Group] Show [BD 05] [AAC 2.0]", ("", "E", "05")),
        ("[Show Title 05] [1080p]", ("", "E", "05")),
        ("[Show Title 05] [AAC 2.0]", ("", "E", "05")),
        ("[Group] Show OVA [Disc 2]", ("", "OVA", "02")),
        ("[Group] Show OVA [Disc 2] [AAC 2.0]", ("", "OVA", "02")),
        // The number after a qualifier takes the same fallback
        ("Show OVA Bonus 01 [AAC 2.0]", ("", "OVA", "01")),
        // Last non-technical bare number wins over an earlier title number (#210)
        ("[Group] Mob Psycho 100 [BD 05]", ("", "E", "05")),
        // Nested and unclosed brackets around audio tags
        ("[Group] [Audio [AAC] 5.1] Show [BD 01]", ("", "E", "01")),
        ("Show OVA [Audio [AAC] 5.1] [BD 01]", ("", "OVA", "01")),
        ("[Group] (Audio (AAC) 5.1) Show [BD 01]", ("", "E", "01")),
        ("Show OVA (Audio (AAC) 5.1) [BD 01]", ("", "OVA", "01")),
        ("[Group Show 01 [AAC 2.0]", ("", "E", "01")),
        // Dot-split codec tags are skipped (and not read as a lone-digit season), while ordinary
        // title letters still parse
        ("Show 01 [H.264]", ("", "E", "01")),
        ("[Group] Show [BD 05] [H.265]", ("", "E", "05")),
        ("Show.01.AC.3.mkv", ("", "E", "01")),
        ("Show.01.MPEG.2.mkv", ("", "E", "01")),
        ("Show.01.MP.4.mkv", ("", "E", "01")),
        ("Show.01.EAC.3.mkv", ("", "E", "01")),
        // Scan and extract pass the file stem, without the extension
        ("Show.01.AC.3", ("", "E", "01")),
        ("Show.01.MPEG.2", ("", "E", "01")),
        ("Show.01.MP.4", ("", "E", "01")),
        ("Show.01.H.264", ("", "E", "01")),
        ("Show 01 [AC.3 Audio]", ("", "E", "01")),
        ("Show 01 [AC-3]", ("", "E", "01")),
        ("Show 01 [E-AC-3]", ("", "E", "01")),
        ("Show 01 [EAC-3]", ("", "E", "01")),
        ("Show 01 [AAC-2.0]", ("", "E", "01")),
        ("[Group] Show 01 [DVD MPEG-4 AVC]", ("", "E", "01")),
        ("Show 01 [H-264]", ("", "E", "01")),
        // Bit depths, frame rates and a CJK-suffixed count are not the fallback episode
        ("[Group] Show 01 [BD 1080p HEVC 10-bit]", ("", "E", "01")),
        ("[Group] Show 01 [1080p 10 bit]", ("", "E", "01")),
        ("[Group] Show 05 [1080p 23.976fps]", ("", "E", "05")),
        ("Frieren 07 全 28話", ("", "E", "07")),
        // A non-technical trailing bracket number wins, and only exact audio layouts are skipped
        ("Show 01 [Disc 2]", ("", "E", "02")),
        ("Show [5.10]", ("", "E", "05.10")),
        ("Show H 01", ("", "E", "01")),
        // Sample rates, bitrates and a qualifier's technical number are not episodes
        ("Show 01 [FLAC 24-bit 48 kHz]", ("", "E", "01")),
        ("Show 01 [AAC 2.0 192 kbps]", ("", "E", "01")),
        ("Show - 07 - Special 10-bit", ("", "E", "07")),
        ("Show - 07 - Special 60 fps", ("", "E", "07")),
        ("Show Special 23.976fps", ("", "SP", "00")),
        // Only whole or NTSC frame rates are skipped, so a dot-split episode before one stays
        ("Show.01.24fps", ("", "E", "01")),
        ("Show.12.24fps", ("", "E", "12")),
        // A closing bracket ends the word before a bare number
        ("Show [BD]05", ("", "E", "05")),
        ("Show OVA [BD]05", ("", "OVA", "05")),
        // A dot after a complete 第 number is a separator, not part of the number
        ("Show 第12.5.1080p", ("", "E", "12.5")),
        ("Show 第12.1080p", ("", "E", "12")),
        // A later qualifier with a glued number counts when an earlier one is title text
        ("Show (2) Special Edition SP 01", ("", "SP", "01")),
        ("Show (2) The OVA Club OAD 01", ("", "OVA", "01")),
        ("Show Special Edition (2) SP 01", ("", "SP", "01")),
        // A number is glued to a qualifier only in the name as written
        ("Show - 07 - Special H.264 02", ("", "E", "07")),
        ("Show - 07 - SP10-bit", ("", "E", "07")),
        ("Show - 07 - OVA23.976fps", ("", "E", "07")),
        // Decimal sample rates and bitrates inside a tag are skipped whole
        ("Show 07 [FLAC 48.0 kHz]", ("", "E", "07")),
        ("Show 07 [DTS 1.5 Mbps]", ("", "E", "07")),
        ("Show.12.5Mbps", ("", "E", "12")),
        ("[Group] Show.12.5Mbps", ("", "E", "12")),
        ("Show.12.5Mbps [1080p]", ("", "E", "12")),
        ("[Group Show.12.5Mbps [1080p]", ("", "E", "12")),
        ("Show 07 [HEVC 12.5 Mbps]", ("", "E", "07")),
        ("Show 07 HEVC 12.5\u{00a0}Mbps", ("", "E", "07")),
        ("Show 07 HEVC 12.5\u{202f}Mbps", ("", "E", "07")),
        ("Show 07 [HEVC 12.5Mbps]", ("", "E", "07")),
        ("Show 07 (HEVC 12.5Mbps)", ("", "E", "07")),
        ("Show 07 [12.5Mbps]", ("", "E", "07")),
        ("Show 07 [HEVC-12.5Mbps]", ("", "E", "07")),
        ("Show [OVA Disc 2 12.5Mbps]", ("", "OVA", "02")),
        ("Show 07 [DVD 720 x 480]", ("", "E", "07")),
        ("Show 01 [DVD 16:9]", ("", "E", "01")),
        ("Show 01 [BD 2.39:1]", ("", "E", "01")),
        // A spaced dash before a technical token is not a marker either
        ("Show-01 - 10-bit", ("", "E", "01")),
        ("Show - 01.10-bit", ("", "E", "01")),
        ("Show - 07 - Special - 10-bit", ("", "E", "07")),
        ("Show - 01.10", ("", "E", "01.10")),
        ("Show - 23.976fps - 01", ("", "E", "01")),
        ("Show - 10", ("", "E", "10")),
        // An explicit EP marker keeps its number
        ("Show EP 10-bit", ("", "E", "10")),
        // A technical token after "." does not become a fractional episode, while genuine
        // fractions stay intact
        ("Show-01.23.976fps", ("", "E", "01")),
        ("Show OVA01.23.976fps", ("", "OVA", "01")),
        ("Show OVA 01.23.976fps", ("", "OVA", "01")),
        ("Show-01.44.1kHz", ("", "E", "01")),
        ("Show-01.10-bit", ("", "E", "01")),
        ("Show-12.5", ("", "E", "12.5")),
        ("Show-12.5.23.976fps", ("", "E", "12.5")),
        ("Show OVA12.5", ("", "OVA", "12.5")),
        // A technical token before a compact dash still leaves the dash glued to a word
        ("Show H.264-05", ("", "E", "05")),
        ("推しの子第2期-05", ("", "E", "05")),
        // A dot-split episode before a sample rate or bitrate stays, and so does a zero-padded
        // "Bit"
        ("Show.01.48kHz", ("", "E", "01")),
        ("Show.01.44.1kHz", ("", "E", "01")),
        ("Show.01.320kbps", ("", "E", "01")),
        ("Show 08 Bit Girl", ("", "E", "08")),
    ]);
}

#[test]
fn test_parse_episode_audio_layout_after_dash() {
    // ADR-0004 amendment 2026-12-02: a spaced dash or a leading zero keeps an audio-layout
    // fraction, a compact dash does not.
    assert_parses(&[
        ("Show - 5.1", ("", "E", "05.1")),
        ("Show-05.1", ("", "E", "05.1")),
        // After a qualifier too: the compact "-5.1" is not a marker, the spaced "- 03" is
        ("Show OVA-5.1 - 03", ("", "OVA", "03")),
    ]);
    assert_eq!(parse_episode("Show-5.1"), None);
}

#[test]
fn test_parse_episode_without_number_returns_none() {
    for input in [
        "Random Movie Title",
        "",
        "[FLAC 5.1]",
        "Show [FLAC 5.1]",
        "Show [4.1]",
        "Show-2024",
        // A decimal with a spaced bitrate unit is a bitrate, even outside a tag
        "Show 12.5 Mbps",
        "Show [HEVC 12.5Mbps]",
        "Show 5.1",
        "Show [AC.3]",
        "Show [MPEG.2]",
        "Show [MPEG.4]",
        "Show [MP.3]",
        "Show [MP.4]",
        // A revision suffix must end the marker
        "Show - 05v10extra",
        "Show - 05v100extra",
    ] {
        assert_eq!(parse_episode(input), None, "Expected None for: {input}");
    }
}

// ─── SUBTITLE LANGUAGE DETECTION TESTS ───────────────────────────────────────

#[test]
fn test_detect_sub_lang_brackets() {
    assert_eq!(detect_sub_lang("EP01[ID]"), "ind");
    assert_eq!(detect_sub_lang("EP01[Indonesian]"), "ind");
    assert_eq!(detect_sub_lang("Show - 01 [Indo]"), "ind");
    assert_eq!(detect_sub_lang("EP01[English]"), "eng");
    assert_eq!(detect_sub_lang("EP01[ENG]"), "eng");
    assert_eq!(detect_sub_lang("EP01[Japanese]"), "jpn");
}

#[test]
fn test_detect_sub_lang_track_patterns() {
    assert_eq!(detect_sub_lang("Show_01_ind_track2"), "ind");
    assert_eq!(detect_sub_lang("Show_01_track2.ind"), "ind");
    assert_eq!(detect_sub_lang("Show_01_tso_track2"), "tso");
    assert_eq!(detect_sub_lang("Show_01_track2.ts"), "ts");
}

#[test]
fn test_detect_sub_lang_suffixes() {
    assert_eq!(detect_sub_lang("Show - 01.ind"), "ind");
    assert_eq!(detect_sub_lang("Show - 01_eng"), "eng");
    assert_eq!(detect_sub_lang("Show - 01 (ind)"), "ind");
    assert_eq!(detect_sub_lang("Show - 01"), "und");
    assert_eq!(detect_sub_lang("Show - 01.xyz"), "und");
}

#[test]
fn test_detect_sub_lang_case_and_shortcodes() {
    assert_eq!(detect_sub_lang("EP01[INDONESIAN]"), "ind");
    assert_eq!(detect_sub_lang("EP01[ind]"), "ind");
    assert_eq!(detect_sub_lang("EP01[id]"), "ind");
    assert_eq!(detect_sub_lang("EP01[en]"), "eng");
    assert_eq!(detect_sub_lang("EP01[eng]"), "eng");
    assert_eq!(detect_sub_lang("EP01[ja]"), "jpn");
    assert_eq!(detect_sub_lang("EP01[jpn]"), "jpn");
}

#[test]
fn test_detect_sub_lang_offset_suffix() {
    assert_eq!(detect_sub_lang("episode_01.ind.[+5s]"), "ind");
    assert_eq!(detect_sub_lang("episode_01.eng.[-3s]"), "eng");
    assert_eq!(detect_sub_lang("episode_01.jpn.[+2.5s]"), "jpn");
    assert_eq!(detect_sub_lang("episode_01.[+5s].ind"), "ind");
}

// ─── EP TYPE LABEL & SEASONS MATCH TESTS ─────────────────────────────────────

#[test]
fn test_ep_type_label() {
    assert_eq!(EpisodeType::Episode.label(), "EP");
    assert_eq!(EpisodeType::Part.label(), "Part");
    assert_eq!(EpisodeType::Ova.label(), "OVA");
    assert_eq!(EpisodeType::Special.label(), "SP");
}

#[test]
fn test_seasons_match() {
    assert!(seasons_match("", ""));
    assert!(seasons_match("", "2"));
    assert!(seasons_match("2", ""));
    assert!(seasons_match("1", "1"));
    assert!(!seasons_match("1", "2"));
}

#[test]
fn test_season_is_exact() {
    assert!(season_is_exact("1", "1"));
    assert!(!season_is_exact("1", "2"));
    // Open matches: an unknown season on either side, or on both, is never exact.
    assert!(!season_is_exact("", "2"));
    assert!(!season_is_exact("2", ""));
    assert!(!season_is_exact("", ""));
}

// ─── DIALOGUE TRACK TESTS ────────────────────────────────────────────────────

#[test]
fn test_is_dialogue_track() {
    assert!(is_dialogue_track("Full Dialogue"));
    assert!(is_dialogue_track("Main"));
    assert!(is_dialogue_track("Indo Sub"));
    assert!(is_dialogue_track("Indonesia"));
    assert!(is_dialogue_track("Complete"));
    assert!(!is_dialogue_track("Signs & Songs"));
    assert!(!is_dialogue_track(""));
    assert!(!is_dialogue_track("Subtitles Track 1"));
}

// ─── SUBTITLE TRACK SELECTION TESTS ──────────────────────────────────────────

#[test]
fn test_select_best_subtitle_track_ignores_non_subtitles() {
    assert_eq!(select_best_subtitle_track(&[], None), None);
    assert_eq!(
        select_best_subtitle_track(&[non_sub_track(1, "jpn")], None),
        None
    );
}

#[test]
fn test_select_best_subtitle_track_language_precedence() {
    let cases = [
        (("eng", "ind"), (2, "ind")),
        (("eng", "id"), (2, "id")),
        (("eng", "und"), (2, "und")),
        (("id", "ind"), (2, "ind")),
        (("en", "eng"), (2, "eng")),
        (("eng", "jpn"), (1, "eng")),
        // Unrecognized languages tie; the lower track ID wins.
        (("zho", "kor"), (1, "zho")),
    ];
    for ((first, second), (tid, lang)) in cases {
        let tracks = [
            track(1, first, "s_text/ass", ""),
            track(2, second, "s_text/ass", ""),
        ];
        assert_eq!(
            select_best_subtitle_track(&tracks, None),
            Some((tid, lang.to_string())),
            "{first} vs {second}"
        );
    }
}

#[test]
fn test_select_best_subtitle_track_prefers_dialogue_within_category() {
    for lang in ["ind", "kor"] {
        let tracks = [
            track(1, lang, "s_text/ass", "Signs"),
            track(2, lang, "s_text/ass", "Full Dialogue"),
        ];
        assert_eq!(
            select_best_subtitle_track(&tracks, None),
            Some((2, lang.to_string()))
        );
    }
}

#[test]
fn test_select_best_subtitle_track_prefers_ass_over_language() {
    let tracks = [
        track(1, "ind", "s_text/utf8", ""),
        track(2, "tso", "s_text/ass", ""),
    ];
    assert_eq!(
        select_best_subtitle_track(&tracks, None),
        Some((2, "tso".to_string()))
    );
}

#[test]
fn test_select_best_subtitle_track_codec_filter() {
    let filter = HashSet::from(["s_text/ass".to_string()]);

    let tracks = [track(1, "ind", "s_text/utf8", "")];
    assert_eq!(select_best_subtitle_track(&tracks, Some(&filter)), None);

    let tracks = [track(1, "ind", "S_TEXT/ASS", "")];
    assert_eq!(
        select_best_subtitle_track(&tracks, Some(&filter)),
        Some((1, "ind".to_string()))
    );
}

#[test]
fn test_score_subtitle_category_ranking() {
    let ranked = [
        ("ind", true),
        ("id", true),
        ("und", true),
        ("eng", true),
        ("en", true),
        ("zho", true),
        ("ind", false),
        ("id", false),
        ("und", false),
        ("eng", false),
        ("en", false),
        ("zho", false),
    ];
    let scores: Vec<i32> = ranked
        .iter()
        .map(|&(lang, is_ass)| score_subtitle_category(lang, is_ass))
        .collect();
    assert!(
        scores.windows(2).all(|w| w[0] > w[1]),
        "scores must strictly decrease in rank order: {scores:?}"
    );
}

// ─── AUDIO PICKER TESTS ──────────────────────────────────────────────────────

fn selected_pos(tracks: &[AudioTrack], video_pos: u32) -> u32 {
    select_audio_track(tracks, video_pos)
        .expect("a track must be selected")
        .pos
}

#[test]
fn test_audio_empty_tracks_returns_none() {
    assert!(select_audio_track(&[], 0).is_none());
}

#[test]
fn test_audio_ranking() {
    let cases = [
        (
            "japanese stereo over english stereo",
            vec![
                audio("eng", 2, "", 1, "A_AAC"),
                audio("jpn", 2, "", 2, "A_AAC"),
            ],
            2,
        ),
        (
            "dialogue over commentary",
            vec![
                audio("jpn", 2, "Commentary", 1, "A_AAC"),
                audio("jpn", 2, "Full Dialogue", 2, "A_AAC"),
            ],
            2,
        ),
        (
            "commentary track skipped",
            vec![
                audio("jpn", 2, "Audio Commentary", 1, "A_AAC"),
                audio("jpn", 2, "Main Audio", 2, "A_AAC"),
            ],
            2,
        ),
        (
            "stereo over surround",
            vec![
                audio("jpn", 6, "", 1, "A_AAC"),
                audio("jpn", 2, "", 2, "A_AAC"),
            ],
            2,
        ),
        (
            "japanese over undetermined",
            vec![
                audio("und", 2, "", 1, "A_AAC"),
                audio("jpn", 2, "", 2, "A_AAC"),
            ],
            2,
        ),
        (
            "stereo fallback without japanese",
            vec![
                audio("eng", 6, "", 1, "A_AAC"),
                audio("eng", 2, "", 2, "A_AAC"),
            ],
            2,
        ),
        (
            "non-commentary english over japanese commentary",
            vec![
                audio("jpn", 2, "Audio Commentary", 1, "A_AAC"),
                audio("eng", 2, "English Stereo", 2, "A_AC3"),
            ],
            2,
        ),
        (
            "earliest of equal tracks",
            vec![
                audio("und", 2, "", 1, "A_AAC"),
                audio("und", 2, "", 2, "A_AAC"),
            ],
            1,
        ),
    ];
    for (label, tracks, expected_pos) in cases {
        assert_eq!(selected_pos(&tracks, 0), expected_pos, "{label}");
    }
}

#[test]
fn test_audio_first_track_after_video_as_last_resort() {
    let tracks = [
        audio("xyz", 6, "Some Audio", 1, "A_AAC"),
        audio("xyz", 6, "Some Audio", 3, "A_AAC"),
    ];
    assert_eq!(selected_pos(&tracks, 2), 3);
}

#[test]
fn test_audio_all_commentary_still_ranks_japanese_first() {
    let tracks = [
        audio("eng", 2, "Commentary", 1, "A_AAC"),
        audio("jpn", 6, "Director Commentary", 2, "A_AAC"),
    ];
    assert_eq!(selected_pos(&tracks, 0), 2);
}

#[test]
fn test_audio_commentary_word_matching() {
    // Both tracks are identical apart from the candidate name, so the earliest-position
    // tie-break only applies when the candidate is NOT excluded as commentary.
    let cases = [
        ("Commentary", 2),
        ("Commentaries", 2),
        ("Comments", 2),
        ("commentary", 2),
        ("Producer Comment", 2),
        ("producer comments", 2),
        ("Audio Description", 2),
        ("AD", 2),
        ("ad", 2),
        ("Extension", 2),
        ("Broadcast", 1),
        ("Addition", 1),
    ];
    for (name, expected_pos) in cases {
        let tracks = [
            audio("eng", 2, name, 1, "A_AAC"),
            audio("eng", 2, "Main Audio", 2, "A_AAC"),
        ];
        assert_eq!(selected_pos(&tracks, 0), expected_pos, "{name:?}");
    }
}

// ─── NAMING & PATH HELPER TESTS ──────────────────────────────────────────────

#[test]
fn test_natural_sort_key() {
    let mut list = vec!["EP10", "EP2", "EP1", "EP20"];
    list.sort_by_key(|s| natural_sort_key(s));
    assert_eq!(list, vec!["EP1", "EP2", "EP10", "EP20"]);
}

#[test]
fn test_resolve_output_dir() {
    let mkv = Path::new("/anime/season01/ep01.mkv");
    let input = Path::new("/anime");
    let out = Path::new("/output");

    assert_eq!(
        resolve_output_dir(mkv, input, Some(out)),
        Path::new("/output/season01")
    );
    assert_eq!(
        resolve_output_dir(mkv, input, None),
        Path::new("/anime/season01")
    );
    // Outside the input tree: flatten into the override.
    assert_eq!(
        resolve_output_dir(Path::new("/elsewhere/ep01.mkv"), input, Some(out)),
        Path::new("/output")
    );
}

#[test]
fn test_item_outcome_wire_format() {
    for (outcome, wire) in [
        (ItemOutcome::Completed, "\"completed\""),
        (ItemOutcome::Skipped, "\"skipped\""),
        (ItemOutcome::Error, "\"error\""),
        (ItemOutcome::Cancelled, "\"cancelled\""),
        (ItemOutcome::Planned, "\"planned\""),
    ] {
        assert_eq!(serde_json::to_string(&outcome).unwrap(), wire);
    }
}

#[test]
fn test_safe_filename_traversal_prevention() {
    assert_eq!(safe_filename(".."), "unnamed");
    assert_eq!(safe_filename("."), "unnamed");
    assert_eq!(safe_filename(""), "unnamed");
    assert_eq!(safe_filename("../../../etc/passwd"), "passwd");
    assert_eq!(safe_filename("font.ttf"), "font.ttf");
    assert_eq!(safe_filename("font:test?.ttf"), "font_test_.ttf");
}

#[test]
fn test_safe_filename_windows_reserved_names() {
    for device in ["con", "CON", "prn", "aux", "NUL"] {
        assert_eq!(safe_filename(device), format!("_{device}"));
        assert_eq!(
            safe_filename(&format!("{device}.ass")),
            format!("_{device}.ass")
        );
    }
    for i in 1..=9 {
        for name in [
            format!("com{i}"),
            format!("COM{i}.ass"),
            format!("lpt{i}"),
            format!("LPT{i}.ass"),
        ] {
            assert_eq!(safe_filename(&name), format!("_{name}"));
        }
    }
    assert_eq!(safe_filename("CoM1.sub"), "_CoM1.sub");
    assert_eq!(safe_filename("LpT3.ttf"), "_LpT3.ttf");

    // Reserved words as substrings, or out-of-range device numbers, are fine.
    for name in [
        "context.ass",
        "auxiliary.ttf",
        "my_con.ass",
        "com10.txt",
        "lpt0.txt",
    ] {
        assert_eq!(safe_filename(name), name);
    }
}

#[test]
fn test_output_stem_restores_base() {
    assert_eq!(
        output_stem("[Group] Title - OVA 01", &EpisodeType::Ova, "01"),
        "OVA01_[Group] Title - OVA 01"
    );
    assert_eq!(
        output_stem("[Group] Title - Special 02", &EpisodeType::Special, "02"),
        "SP02_[Group] Title - Special 02"
    );
    assert_eq!(
        output_stem("[Group] Title - 01", &EpisodeType::Episode, "01"),
        "[Group] Title - 01"
    );
}

// ─── FILE PROMOTION TESTS ────────────────────────────────────────────────────

#[test]
fn test_promote_file_basic_and_overwrite() {
    let tmp = tempdir().unwrap();
    let staged = tmp.path().join("staged.txt");
    let dest = tmp.path().join("sub_dir").join("final.txt");

    std::fs::write(&staged, b"initial content").unwrap();
    assert!(promote_file(&staged, &dest).is_ok());
    assert!(!staged.exists());
    assert_eq!(std::fs::read(&dest).unwrap(), b"initial content");

    let staged2 = tmp.path().join("staged2.txt");
    std::fs::write(&staged2, b"updated content").unwrap();
    assert!(promote_file(&staged2, &dest).is_ok());
    assert!(!staged2.exists());
    assert_eq!(std::fs::read(&dest).unwrap(), b"updated content");
}

/// A missing `staged` fails the opening `rename` with `NotFound` and creates no destination.
/// `std::fs::copy` would fail the same way, so this cannot show whether the copy fallback
/// ran; `test_promote_file_readonly_source_parent_returns_error` covers the gate itself.
#[test]
fn test_promote_file_missing_source_creates_no_destination() {
    let tmp = tempdir().unwrap();
    let staged = tmp.path().join("does_not_exist.bin");
    let dest = tmp.path().join("out").join("final.bin");

    let err = promote_file(&staged, &dest).expect_err("missing staged file must not promote");
    assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
    assert!(
        !dest.exists(),
        "failed promotion must not create the destination"
    );
}

/// The one case where gating the copy fallback on a device boundary changes the outcome.
///
/// `rename(2)` requires write permission on both parents. With the staged file's directory
/// read-only, the rename fails `PermissionDenied` although a copy could still read the
/// payload; `promote_file` deliberately reports the error instead of copying.
///
/// Root bypasses the mode bits, which would let the rename succeed, so the test skips there.
#[cfg(unix)]
#[test]
fn test_promote_file_readonly_source_parent_returns_error() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    if std::fs::metadata("/proc/self").is_ok_and(|m| m.uid() == 0) {
        eprintln!("skipped: root bypasses directory permissions");
        return;
    }

    let tmp = tempdir().unwrap();
    let staged_dir = tmp.path().join("staged_dir");
    std::fs::create_dir(&staged_dir).unwrap();
    let staged = staged_dir.join("payload.bin");
    std::fs::write(&staged, b"payload").unwrap();
    std::fs::set_permissions(&staged_dir, std::fs::Permissions::from_mode(0o555)).unwrap();

    let dest = tmp.path().join("final.bin");
    let err = promote_file(&staged, &dest).expect_err("a read-only source parent must not promote");

    // Restore write permission so the tempdir can be torn down.
    std::fs::set_permissions(&staged_dir, std::fs::Permissions::from_mode(0o755)).unwrap();

    assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
    assert!(
        !dest.exists(),
        "a refused promotion must not create the destination"
    );
}

/// A directory sitting at `final_path` must not be moved aside to `.bak.*` or replaced:
/// `promote_file` returns an error, leaving the directory, its contents, and `staged` intact.
#[test]
fn test_promote_file_does_not_replace_directory() {
    let tmp = tempdir().unwrap();
    let staged = tmp.path().join("staged.mkv");
    std::fs::write(&staged, b"new payload").unwrap();

    let dest = tmp.path().join("existing.mkv");
    std::fs::create_dir(&dest).unwrap();
    let child = dest.join("keep.txt");
    std::fs::write(&child, b"do not touch").unwrap();

    let err = promote_file(&staged, &dest).expect_err("directory at target must not be replaced");
    assert_eq!(err.kind(), std::io::ErrorKind::IsADirectory);

    assert!(dest.is_dir(), "target directory must remain a directory");
    assert_eq!(std::fs::read(&child).unwrap(), b"do not touch");
    assert_eq!(std::fs::read(&staged).unwrap(), b"new payload");

    let mut entries: Vec<_> = std::fs::read_dir(tmp.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    entries.sort();
    assert_eq!(
        entries,
        ["existing.mkv", "staged.mkv"],
        "promotion must leave no .bak.* sibling behind"
    );
}

/// An empty directory at `final_path` is refused too, by the check before the first rename.
#[test]
fn test_promote_file_does_not_replace_empty_directory() {
    let tmp = tempdir().unwrap();
    let staged = tmp.path().join("staged.mkv");
    std::fs::write(&staged, b"new payload").unwrap();
    let dest = tmp.path().join("existing.mkv");
    std::fs::create_dir(&dest).unwrap();

    let err = promote_file(&staged, &dest).expect_err("empty directory must not be replaced");
    assert_eq!(err.kind(), std::io::ErrorKind::IsADirectory);
    assert!(dest.is_dir(), "target directory must remain a directory");
    assert_eq!(std::fs::read(&staged).unwrap(), b"new payload");

    let mut entries: Vec<_> = std::fs::read_dir(tmp.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    entries.sort();
    assert_eq!(entries, ["existing.mkv", "staged.mkv"]);
}

#[cfg(unix)]
fn second_mount_tempdir(src_dir: &std::path::Path) -> Option<tempfile::TempDir> {
    use std::os::unix::fs::MetadataExt;
    use tempfile::Builder;

    let src_dev = std::fs::metadata(src_dir).unwrap().dev();
    ["/var/tmp", "/dev/shm", "/run"]
        .into_iter()
        .map(std::path::PathBuf::from)
        .find_map(|p| {
            if !p.is_dir() || !std::fs::metadata(&p).is_ok_and(|m| m.dev() != src_dev) {
                return None;
            }
            Builder::new().prefix("mkvcore_test_").tempdir_in(&p).ok()
        })
}

/// Covers the copy fallback for a genuine `EXDEV`. Skips where the host offers no second
/// filesystem, which is the only portable way to force one.
#[cfg(unix)]
#[test]
fn test_promote_file_cross_device_copy() {
    let src_dir = tempdir().unwrap();
    let Some(dest_dir) = second_mount_tempdir(src_dir.path()) else {
        eprintln!(
            "skipped: no writable second filesystem available to force a cross-device rename"
        );
        return;
    };

    let staged = src_dir.path().join("staged.bin");
    std::fs::write(&staged, b"cross-device payload").unwrap();
    let dest = dest_dir.path().join("final.bin");

    promote_file(&staged, &dest).expect("a genuine EXDEV must fall through to the copy");
    assert_eq!(std::fs::read(&dest).unwrap(), b"cross-device payload");
    assert!(!staged.exists(), "the copy path consumes the staged file");

    // Count entries rather than filtering on a prefix, so a leaked temporary sibling or
    // `.bak.` backup is caught whatever it is named.
    let leftovers: Vec<_> = std::fs::read_dir(dest_dir.path())
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.file_name())
        .filter(|name| name != "final.bin")
        .collect();
    assert!(
        leftovers.is_empty(),
        "promotion must leave only 'final.bin', found: {leftovers:?}"
    );
}

/// On a cross-device promotion, a directory sitting at `final_path` is rejected before copying
/// with `IsADirectory`, leaving the directory, its contents, and `staged` intact with no
/// `.tmp_promote_*` or `.bak.*` leftovers.
///
/// Removing read permission on `staged` pins "no copy" for non-root runs: the up-front check
/// returns before any rename or copy, whereas falling through to `std::fs::copy` would fail with
/// `PermissionDenied` instead of `IsADirectory`.
#[cfg(unix)]
#[test]
fn test_promote_file_cross_device_does_not_replace_directory() {
    use std::os::unix::fs::PermissionsExt;

    let src_dir = tempdir().unwrap();
    let Some(dest_dir) = second_mount_tempdir(src_dir.path()) else {
        eprintln!(
            "skipped: no writable second filesystem available to force a cross-device rename"
        );
        return;
    };

    let staged = src_dir.path().join("staged.bin");
    std::fs::write(&staged, b"cross-device payload").unwrap();
    std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o000)).unwrap();

    let dest = dest_dir.path().join("final.bin");
    std::fs::create_dir(&dest).unwrap();
    let child = dest.join("keep.txt");
    std::fs::write(&child, b"do not touch").unwrap();

    let result = promote_file(&staged, &dest);
    // Restore permissions before asserting or tearing down `src_dir`.
    std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o644)).unwrap();

    let err = result.expect_err("cross-device promotion must not replace a directory");
    assert_eq!(err.kind(), std::io::ErrorKind::IsADirectory);
    assert!(dest.is_dir(), "target directory must remain a directory");
    assert_eq!(std::fs::read(&child).unwrap(), b"do not touch");
    assert_eq!(std::fs::read(&staged).unwrap(), b"cross-device payload");

    let entries: Vec<_> = std::fs::read_dir(dest_dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        entries,
        ["final.bin"],
        "cross-device refusal must leave no .tmp_promote_* or .bak.* siblings"
    );
}

/// A symlink to a directory at `final_path` is a link, not a directory: the cross-device copy
/// replaces the link itself (`symlink_metadata`, not `metadata`) and leaves its target intact.
#[cfg(unix)]
#[test]
fn test_promote_file_cross_device_replaces_symlink_to_directory() {
    let src_dir = tempdir().unwrap();
    let Some(dest_dir) = second_mount_tempdir(src_dir.path()) else {
        eprintln!(
            "skipped: no writable second filesystem available to force a cross-device rename"
        );
        return;
    };

    let staged = src_dir.path().join("staged.bin");
    std::fs::write(&staged, b"cross-device payload").unwrap();
    let target = dest_dir.path().join("real_dir");
    std::fs::create_dir(&target).unwrap();
    std::fs::write(target.join("keep.txt"), b"do not touch").unwrap();
    let dest = dest_dir.path().join("final.bin");
    std::os::unix::fs::symlink(&target, &dest).unwrap();

    promote_file(&staged, &dest).expect("a symlink at the target is replaced, not followed");
    assert!(dest.symlink_metadata().unwrap().is_file());
    assert_eq!(std::fs::read(&dest).unwrap(), b"cross-device payload");
    assert_eq!(
        std::fs::read(target.join("keep.txt")).unwrap(),
        b"do not touch"
    );

    let mut entries: Vec<_> = std::fs::read_dir(dest_dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    entries.sort();
    assert_eq!(entries, ["final.bin", "real_dir"]);
}

/// A rename failure after the cross-device copy returns the OS error, keeps `staged`, and
/// removes the temporary sibling. A trailing slash on an existing file forces it: Linux checks
/// the mount (`EXDEV`) before the trailing slash, so only the same-device rename of the
/// temporary sibling hits `ENOTDIR`.
#[cfg(target_os = "linux")]
#[test]
fn test_promote_file_cross_device_rename_failure_preserves_error_and_cleans_up() {
    let src_dir = tempdir().unwrap();
    let Some(dest_dir) = second_mount_tempdir(src_dir.path()) else {
        eprintln!(
            "skipped: no writable second filesystem available to force a cross-device rename"
        );
        return;
    };

    let staged = src_dir.path().join("staged.bin");
    std::fs::write(&staged, b"cross-device payload").unwrap();
    let existing = dest_dir.path().join("final.bin");
    std::fs::write(&existing, b"old").unwrap();
    let mut dest = existing.clone().into_os_string();
    dest.push("/");
    // Premise: the first rename reports EXDEV (18), not ENOTDIR, so the copy path runs.
    let probe = std::fs::rename(&staged, Path::new(&dest)).unwrap_err();
    assert_eq!(
        probe.raw_os_error(),
        Some(18),
        "expected EXDEV, got {probe}"
    );

    let err = promote_file(&staged, Path::new(&dest)).expect_err("a trailing slash on a file");
    assert_eq!(
        err.raw_os_error(),
        Some(20),
        "expected the OS ENOTDIR, got {err}"
    );
    assert_eq!(std::fs::read(&staged).unwrap(), b"cross-device payload");
    assert_eq!(std::fs::read(&existing).unwrap(), b"old");

    let entries: Vec<_> = std::fs::read_dir(dest_dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        entries,
        ["final.bin"],
        "a failed promotion must leave no .tmp_promote_* or .bak.* siblings"
    );
}

/// A Windows junction at `final_path` is a directory entry (`is_symlink_dir`): promotion is
/// refused before the first rename (which std would otherwise let replace the junction), the
/// junction stays in place, and its target stays intact.
#[cfg(windows)]
#[test]
fn test_promote_file_does_not_replace_junction() {
    use std::os::windows::fs::FileTypeExt;

    let tmp = tempdir().unwrap();
    let staged = tmp.path().join("staged.mkv");
    std::fs::write(&staged, b"new payload").unwrap();
    let target = tmp.path().join("real_dir");
    std::fs::create_dir(&target).unwrap();
    std::fs::write(target.join("keep.txt"), b"do not touch").unwrap();
    let dest = tmp.path().join("existing.mkv");
    let output = std::process::Command::new("cmd.exe")
        .args(["/C", "mklink", "/J"])
        .arg(&dest)
        .arg(&target)
        .output()
        .expect("cmd.exe must be available to create a directory junction");
    assert!(
        output.status.success(),
        "mklink /J failed: {}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let err = promote_file(&staged, &dest).expect_err("a junction at the target must be refused");
    assert_eq!(err.kind(), std::io::ErrorKind::IsADirectory);
    assert!(
        dest.symlink_metadata()
            .unwrap()
            .file_type()
            .is_symlink_dir(),
        "the junction must remain at the target"
    );
    assert_eq!(std::fs::read(&staged).unwrap(), b"new payload");
    assert_eq!(
        std::fs::read(target.join("keep.txt")).unwrap(),
        b"do not touch"
    );

    let mut entries: Vec<_> = std::fs::read_dir(tmp.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    entries.sort();
    assert_eq!(
        entries,
        ["existing.mkv", "real_dir", "staged.mkv"],
        "promotion must leave no .bak.* sibling behind"
    );
}

#[test]
fn test_unique_file_token_distinct() {
    let tokens: HashSet<String> = (0..64).map(|_| unique_file_token()).collect();
    assert_eq!(tokens.len(), 64);
}
