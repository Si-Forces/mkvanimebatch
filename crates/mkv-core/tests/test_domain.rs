use mkv_core::domain::{
    detect_sub_lang, natural_sort_key, output_stem, parse_episode, promote_file,
    resolve_output_dir, safe_filename, score_subtitle_category, season_is_exact, seasons_match,
    select_audio_track, select_best_subtitle_track, subtitle_dialogue_level, unique_file_token,
    AudioTrack, DialogueLevel, EpisodeInfo, EpisodeType, MkvTrack, TrackProperties,
};
use mkv_core::language::{canonical, matching_languages};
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
        commentary: false,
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
        // A word after the number is a suffix only when it is exactly END/FIN/FINAL
        (
            "Fullmetal Alchemist Brotherhood - 64 FINAL [BD 1080p]",
            ("", "E", "64"),
        ),
        ("[Group] Show - 26 Finale [1080p]", ("", "E", "26")),
        ("Show - 07 Finding Home", ("", "E", "07")),
        ("[Group] Show 12 Final", ("", "E", "12")),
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
        // Dot-delimited titles
        ("Show.01.1080p.mkv", ("", "E", "01")),
        ("Dr. Stone - 01", ("", "E", "01")),
        ("Fate.Zero - 01", ("", "E", "01")),
        ("Steins.Gate.01.mkv", ("", "E", "01")),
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
        ("Show 第 2 季第 5 話", ("", "E", "05")),
        ("Show 第 3 部 05", ("", "E", "05")),
        ("Show 第12巻 - 03", ("", "E", "03")),
        // A counter kanji that starts a title word is not a counter
        ("Show 第07 季節のはじまり", ("", "E", "07")),
        ("Show 第07 巻き戻し", ("", "E", "07")),
        // Other CJK episode counters, and none, still mark the episode
        ("[Group] Show 第01话 [1080P]", ("", "E", "01")),
        ("Show 第01集", ("", "E", "01")),
        ("Show 第12回", ("", "E", "12")),
        ("Show 第01", ("", "E", "01")),
        // A dash glued to the word before it ranks below spaced markers
        ("[Group] Show-01 [1080p]", ("", "E", "01")),
        ("葬送のフリーレン-05", ("", "E", "05")),
        ("葬送のフリーレン\u{2013}05", ("", "E", "05")),
        ("[Group] One Piece-1089 [1080p]", ("", "E", "1089")),
        ("Mob Psycho 100-05", ("", "E", "05")),
        ("Show-07 - Special Service", ("", "E", "07")),
        ("Show-12ENDv2", ("", "E", "12")),
        ("Show - 05v10", ("", "E", "05")),
        ("Show-05v10", ("", "E", "05")),
        ("Show 05v10", ("", "E", "05")),
        ("Show SP-03 - The OVA Club", ("", "SP", "03")),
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
        // An accented title word keeps its season
        ("Pokémon 2 Part - 01", ("2", "E", "01")),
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
        // Last non-technical bare number wins over an earlier title number
        ("[Group] Mob Psycho 100 [BD 05]", ("", "E", "05")),
        // Codec tags are skipped
        ("Show 01 [H.264]", ("", "E", "01")),
        ("[Group] Show [BD 05] [H.265]", ("", "E", "05")),
        ("Show.01.AC.3.mkv", ("", "E", "01")),
        ("Show 01 [AC-3]", ("", "E", "01")),
        ("Show 01 [E-AC-3]", ("", "E", "01")),
        ("Show 01 [AAC-2.0]", ("", "E", "01")),
        ("[Group] Show 01 [DVD MPEG-4 AVC]", ("", "E", "01")),
        // Bit depths, frame rates, sample rates, bitrates, resolutions and aspect ratios
        ("[Group] Show 01 [BD 1080p HEVC 10-bit]", ("", "E", "01")),
        ("[Group] Show 01 [1080p 10 bit]", ("", "E", "01")),
        ("[Group] Show 05 [1080p 23.976fps]", ("", "E", "05")),
        ("Frieren 07 全 28話", ("", "E", "07")),
        ("Show 01 [Disc 2]", ("", "E", "02")),
        ("Show 01 [FLAC 24-bit 48 kHz]", ("", "E", "01")),
        ("Show 01 [AAC 2.0 192 kbps]", ("", "E", "01")),
        ("Show - 07 - Special 10-bit", ("", "E", "07")),
        ("Show - 07 - Special 60 fps", ("", "E", "07")),
        ("Show Special 23.976fps", ("", "SP", "00")),
        ("Show.01.24fps", ("", "E", "01")),
        ("Show [BD]05", ("", "E", "05")),
        ("Show 第12.5.1080p", ("", "E", "12.5")),
        ("Show 第12.1080p", ("", "E", "12")),
        ("Show (2) Special Edition SP 01", ("", "SP", "01")),
        ("Show - 07 - Special H.264 02", ("", "E", "07")),
        ("Show - 07 - SP10-bit", ("", "E", "07")),
        ("Show 07 [FLAC 48.0 kHz]", ("", "E", "07")),
        ("Show 07 [DTS 1.5 Mbps]", ("", "E", "07")),
        ("Show 07 [HEVC 12.5 Mbps]", ("", "E", "07")),
        ("Show 07 [DVD 720 x 480]", ("", "E", "07")),
        ("Show 01 [DVD 16:9]", ("", "E", "01")),
        ("Show-01 - 10-bit", ("", "E", "01")),
        ("Show - 01.10-bit", ("", "E", "01")),
        ("Show - 23.976fps - 01", ("", "E", "01")),
        ("Show-01.23.976fps", ("", "E", "01")),
        ("Show OVA01.23.976fps", ("", "OVA", "01")),
        ("Show-12.5", ("", "E", "12.5")),
        ("Show H.264-05", ("", "E", "05")),
        ("Show.01.48kHz", ("", "E", "01")),
        ("Show.01.44.1kHz", ("", "E", "01")),
        ("Show.01.320kbps", ("", "E", "01")),
        ("Show 08 Bit Girl", ("", "E", "08")),
    ]);
}

#[test]
fn test_parse_episode_audio_layout_after_dash() {
    assert_parses(&[
        ("Show - 5.1", ("", "E", "05.1")),
        ("Show-05.1", ("", "E", "05.1")),
        ("Show OVA-5.1 - 03", ("", "OVA", "03")),
    ]);
    assert_eq!(parse_episode("Show-5.1"), None);
}

#[test]
fn test_parse_episode_without_number_returns_none() {
    for input in [
        "Random Movie Title",
        "Movie (2020)",
        "",
        "Trailer",
        "OST",
        "Show Complete Series",
        "Show Batch",
        "Show Season 1",
        "Show Movie",
        "Show NCED",
        "Show NCOP",
        "Show Menu",
        "Show PV",
        "[FLAC 5.1]",
        "Show [FLAC 5.1]",
        "Show [4.1]",
        "Show-2024",
        "Show 12.5 Mbps",
        "Show [HEVC 12.5Mbps]",
        "Show 5.1",
        "Show [AC.3]",
        "Show - 05v10extra",
    ] {
        assert_eq!(parse_episode(input), None, "Expected None for: {input}");
    }
}

// ─── SUBTITLE LANGUAGE DETECTION TESTS ───────────────────────────────────────

#[test]
fn language_search_and_track_tags_share_the_iso_catalog() {
    for (code, name, alias, tag) in [
        ("zho", "Chinese", "chi", "zh-Hant"),
        ("msa", "Malay", "may", "ms-MY"),
        ("deu", "German", "ger", "DE"),
        ("tso", "Tsonga", "ts", "ts-ZA"),
    ] {
        for query in [&name.to_lowercase(), code, alias] {
            assert!(matching_languages(query).any(|found| found == code));
        }
        assert_eq!(canonical(alias), Some(code));
        assert_eq!(canonical(tag), Some(code));
    }
    for tag in ["und", "mul", "mis", "zxx", "qaa", "xyz", ""] {
        assert_eq!(canonical(tag), None);
    }
}

#[test]
fn test_detect_sub_lang_brackets() {
    assert_eq!(detect_sub_lang("EP01[ID]"), "id");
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
fn test_detect_sub_lang_structured_tags_and_release_word_collisions() {
    for (stem, expected) in [
        ("Show 01 [NORWEGIAN BOKMÅL]", "nob"),
        ("Show 01 track3_hi", "hi"),
        ("Show 01 WEB-DL_track3_hi", "hi"),
        ("Show 01.es-419_track3_hi", "hi"),
        ("Show 05 track3_eng.signs", "eng"),
        ("To-Love-Ru - 01.eng", "eng"),
        ("Id-Invaded - 01 [English]", "eng"),
        ("My-HiME - 01.ind", "ind"),
        ("Hi-Score Girl - 01", "und"),
        ("[Group] Hi-Fi Girl - 01", "und"),
        ("En-US Show - 01", "und"),
        ("Show 01 Take It", "und"),
        ("No-Game No-Life - 01", "und"),
        ("Show 01.en-forced", "en"),
        ("Show 01.eng_forced", "eng"),
        ("Show 01.en-forced.v2", "en"),
        ("Show 01.en.forced", "en"),
        ("Show 01.eng.sdh", "eng"),
        ("Show 01.hi.sdh", "und"),
        ("Show 01 [ENG] [und]", "und"),
        ("Show 01 [ENG] (und)", "und"),
        ("Show 01.und-Latn", "und-Latn"),
        ("Show 01.en-US-forced", "en-US"),
        ("Show 01.en-signs", "en"),
        ("Show 01.pt-full", "pt"),
        ("Show 01 [es-419-forced]", "es-419"),
        ("Show 01.es-419-SDH", "es-419"),
        ("Show 01 es-419", "es-419"),
        ("Show 01.es-419-HI", "es-419"),
        ("Show 01.en-HI", "en"),
        ("Show 01.hi-IN-HI", "hi-IN"),
        ("Show 01.es-419-CC", "es-419"),
        ("Show 01.en-CC", "en-CC"),
        ("Show 01 pt-BR [Signs]", "pt-BR"),
        ("es-419.Show 01", "es-419"),
        ("Show 01 [es-419] [English]", "eng"),
        ("Show 01.es-419.en-GB", "en-GB"),
        ("Show 01.hi", "und"),
        ("Show 01 [hi]", "hi"),
        ("Show 01 [Hi-Res Audio]", "und"),
        ("Show 01 [Hi-Res]", "und"),
        ("Show 01 [CR-WEB]", "und"),
        ("Show 01 [zh-Hant-TW]", "zh-Hant-TW"),
        ("Show 01_track2.hin.signs", "hin"),
        ("Show 01_pt-BR_track3_full", "pt-BR"),
        ("Show 01.fin", "und"),
        ("Show 01.new", "und"),
        ("Show 01.pro", "und"),
        ("Show 01.fan", "und"),
        ("Show 01.fi", "fi"),
        ("Show 01.hin", "hin"),
        ("[SSA] Show - 01", "und"),
        ("[sam] Show - 01 [BD 1080p FLAC]", "und"),
        ("[SSA] Show - 01.eng", "eng"),
        ("[ENG] Show - 01", "eng"),
        ("[CR] Show 01 [Finnish]", "fin"),
        ("[CR] Show 01", "und"),
        ("[Group] [CR] Show 01", "und"),
        ("Show 01 [CR]", "und"),
        ("Show 01 [cr]", "cr"),
        ("Show 01 (hi)", "hi"),
        ("Show 01 [French]", "fra"),
        ("Show 01 [Hindi]", "hin"),
        ("Show 01.pt-BR", "pt-BR"),
        ("Show 01.zh-Hans", "zh-Hans"),
        ("Show 01_en-GB_track3", "en-GB"),
        ("Show 01_track3_hi-IN", "hi-IN"),
        ("Show 01_track3.xyz", "und"),
        ("Show 01.eng-GB", "en-GB"),
        ("Show 01 [fre-CA]", "fr-CA"),
        ("Show 01 (spa-MX)", "es-MX"),
        ("Show 01_chi-Hant_track3", "zh-Hant"),
        ("Show 01 en-gb", "en-GB"),
        ("Show 01_track2.zh-hans", "zh-Hans"),
        ("Show 01 [eng-gb-forced]", "en-GB"),
    ] {
        assert_eq!(detect_sub_lang(stem), expected, "{stem}");
    }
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
    assert_eq!(detect_sub_lang("EP01[id]"), "id");
    assert_eq!(detect_sub_lang("EP01[en]"), "en");
    assert_eq!(detect_sub_lang("EP01[eng]"), "eng");
    assert_eq!(detect_sub_lang("EP01[ja]"), "ja");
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
fn test_subtitle_dialogue_level() {
    let cases = [
        ("Full Dialogue", DialogueLevel::Dialogue),
        ("Main", DialogueLevel::Dialogue),
        ("Indo Sub", DialogueLevel::Dialogue),
        ("Indonesia", DialogueLevel::Dialogue),
        ("Complete", DialogueLevel::Dialogue),
        ("Full + Signs & Songs", DialogueLevel::Dialogue),
        ("[Full Dialogue]", DialogueLevel::Dialogue),
        ("", DialogueLevel::Unmarked),
        ("Subtitles Track 1", DialogueLevel::Unmarked),
        ("Signs & Songs", DialogueLevel::SignsOnly),
        ("Signs.Indonesian", DialogueLevel::SignsOnly),
        ("Signs Indonesian", DialogueLevel::SignsOnly),
        ("Indonesian (Songs)", DialogueLevel::SignsOnly),
        ("Karaoke Indonesian", DialogueLevel::SignsOnly),
        ("Forced Indonesian", DialogueLevel::SignsOnly),
    ];
    for (name, expected) in cases {
        assert_eq!(subtitle_dialogue_level(name), expected, "{name:?}");
    }
}

// ─── SUBTITLE TRACK SELECTION TESTS ──────────────────────────────────────────

#[test]
fn test_select_best_subtitle_track_ignores_non_subtitles() {
    assert_eq!(select_best_subtitle_track(&[], None, None), None);
    assert_eq!(
        select_best_subtitle_track(&[non_sub_track(1, "jpn")], None, None),
        None
    );
}

#[test]
fn test_select_best_subtitle_track_language_precedence() {
    let cases = [
        (("eng", "ind"), (2, "ind")),
        (("eng", "id"), (2, "id")),
        (("eng", "und"), (2, "und")),
        (("eng", "und-Latn"), (2, "und-Latn")),
        (("id", "ind"), (1, "id")),
        (("en", "eng"), (1, "en")),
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
            select_best_subtitle_track(&tracks, None, None),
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
            select_best_subtitle_track(&tracks, None, None),
            Some((2, lang.to_string()))
        );
    }
}

#[test]
fn test_select_best_subtitle_track_prefers_unmarked_over_signs() {
    let tracks = [
        track(2, "eng", "s_text/ass", "Signs & Songs"),
        track(3, "eng", "s_text/ass", "English"),
    ];
    assert_eq!(
        select_best_subtitle_track(&tracks, None, None),
        Some((3, "eng".to_string()))
    );
}

#[test]
fn test_select_best_subtitle_track_prefers_ass_over_language() {
    let tracks = [
        track(1, "ind", "s_text/utf8", ""),
        track(2, "tso", "s_text/ass", ""),
    ];
    assert_eq!(
        select_best_subtitle_track(&tracks, None, None),
        Some((2, "tso".to_string()))
    );
}

#[test]
fn preferred_embedded_subtitle_preserves_the_matching_tag_and_breaks_ties_by_dialogue() {
    let mut tracks = [
        track(1, "ind", "S_TEXT/ASS", ""),
        track(2, "eng", "S_TEXT/SSA", "Signs"),
        track(3, "und", "S_TEXT/SSA", "Dialogue"),
    ];
    tracks[2].properties.language_ietf = Some("en-GB".into());
    for (preference, id, tag) in [("eng", 3, "en-GB"), ("spa", 1, "ind")] {
        assert_eq!(
            select_best_subtitle_track(&tracks, None, Some(preference)),
            Some((id, tag.into()))
        );
    }
}

#[test]
fn mixed_legacy_and_ietf_subtitles_break_ties_by_dialogue() {
    for (legacy, ietf) in [
        ("ind", "id-ID"),
        ("ind", "id"),
        ("eng", "en-US"),
        ("und", "und-Latn"),
    ] {
        let mut tracks = [
            track(1, legacy, "S_TEXT/ASS", "Signs"),
            track(2, legacy, "S_TEXT/ASS", "Dialogue"),
        ];
        tracks[1].properties.language_ietf = Some(ietf.into());
        for preferred in [None, Some("jpn")] {
            assert_eq!(
                select_best_subtitle_track(&tracks, None, preferred),
                Some((2, ietf.into())),
                "legacy={legacy} ietf={ietf} preferred={preferred:?}"
            );
        }
    }
}

#[test]
fn test_select_best_subtitle_track_codec_filter() {
    let filter = HashSet::from(["s_text/ass".to_string()]);

    let tracks = [track(1, "ind", "s_text/utf8", "")];
    assert_eq!(
        select_best_subtitle_track(&tracks, Some(&filter), None),
        None
    );

    let tracks = [track(1, "ind", "S_TEXT/ASS", "")];
    assert_eq!(
        select_best_subtitle_track(&tracks, Some(&filter), None),
        Some((1, "ind".to_string()))
    );
}

#[test]
fn test_score_subtitle_category_ranking() {
    let ranked = [
        ("ind", true),
        ("und", true),
        ("eng", true),
        ("zho", true),
        ("ind", false),
        ("und", false),
        ("eng", false),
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
    for is_ass in [true, false] {
        for (alias, canon) in [
            ("id", "ind"),
            ("id-ID", "ind"),
            ("IND", "ind"),
            ("en", "eng"),
            ("en-GB", "eng"),
        ] {
            assert_eq!(
                score_subtitle_category(alias, is_ass),
                score_subtitle_category(canon, is_ass),
                "{alias} vs {canon} (is_ass={is_ass})"
            );
        }
    }
}

// ─── AUDIO PICKER TESTS ──────────────────────────────────────────────────────

fn selected_pos(tracks: &[AudioTrack], video_pos: u32) -> u32 {
    select_audio_track(tracks, video_pos, None)
        .expect("a track must be selected")
        .pos
}

#[test]
fn test_audio_empty_tracks_returns_none() {
    assert!(select_audio_track(&[], 0, None).is_none());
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
            "tagged und surround over french stereo",
            vec![
                audio("und", 6, "", 1, "A_AAC"),
                audio("fra", 2, "", 2, "A_AAC"),
            ],
            1,
        ),
        (
            "french stereo over untagged surround",
            vec![
                audio("", 6, "", 1, "A_AAC"),
                audio("fra", 2, "", 2, "A_AAC"),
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
        (
            "dialogue cue in parentheses counts for audio",
            vec![
                audio("jpn", 2, "Japanese", 1, "A_AAC"),
                audio("jpn", 2, "Japanese (Main)", 2, "A_AAC"),
            ],
            2,
        ),
        (
            "indonesian word does not boost audio track",
            vec![
                audio("und", 2, "Japanese", 1, "A_AAC"),
                audio("und", 2, "Indonesian Dub", 2, "A_AAC"),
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
fn preferred_audio_uses_stereo_dialogue_then_position_within_its_language() {
    let tracks = [
        audio("en-GB", 6, "", 1, "A_AAC"),
        audio("eng", 6, "Main", 3, "A_AAC"),
        audio("jpn", 2, "Main", 4, "A_AAC"),
        audio("eng", 2, "", 5, "A_AAC"),
        audio("en", 2, "Dialogue", 6, "A_AAC"),
        audio("en", 2, "Commentary", 7, "A_AAC"),
    ];
    for (length, requested, expected) in
        [(3, "eng", 1), (4, "eng", 5), (6, "eng", 6), (6, "deu", 4)]
    {
        assert_eq!(
            select_audio_track(&tracks[..length], 2, Some(requested))
                .unwrap()
                .pos,
            expected
        );
    }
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
fn test_safe_filename_traversal_prevention() {
    assert_eq!(safe_filename(".."), "unnamed");
    assert_eq!(safe_filename("."), "unnamed");
    assert_eq!(safe_filename(""), "unnamed");
    assert_eq!(safe_filename("../../../etc/passwd"), "passwd");
    assert_eq!(safe_filename("font.ttf"), "font.ttf");
    assert_eq!(safe_filename("font:test?.ttf"), "font_test_.ttf");
}

#[test]
fn test_safe_filename_prefixes_windows_device_names() {
    // Windows cannot write a font attachment named after a device, whatever its extension.
    assert_eq!(safe_filename("CON.ttf"), "_CON.ttf");
    assert_eq!(safe_filename("Consolas.ttf"), "Consolas.ttf");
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

#[test]
fn test_promote_file_missing_source_creates_no_destination() {
    let tmp = tempdir().unwrap();
    let staged = tmp.path().join("does_not_exist.bin");
    let dest = tmp.path().join("out").join("final.bin");

    let err = promote_file(&staged, &dest).expect_err("missing staged file must not promote");
    assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
    assert!(!dest.exists());
}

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
    assert!(dest.is_dir());
    assert_eq!(std::fs::read(&child).unwrap(), b"do not touch");
    assert_eq!(std::fs::read(&staged).unwrap(), b"new payload");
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

#[cfg(unix)]
#[test]
fn test_promote_file_cross_device_copy() {
    let src_dir = tempdir().unwrap();
    let Some(dest_dir) = second_mount_tempdir(src_dir.path()) else {
        eprintln!("skipped: no writable second filesystem available");
        return;
    };

    let staged = src_dir.path().join("staged.bin");
    std::fs::write(&staged, b"cross-device payload").unwrap();
    let dest = dest_dir.path().join("final.bin");

    promote_file(&staged, &dest).expect("cross-device copy fallback should succeed");
    assert_eq!(std::fs::read(&dest).unwrap(), b"cross-device payload");
    assert!(!staged.exists());
}

#[test]
fn test_unique_file_token_distinct() {
    let tokens: HashSet<String> = (0..64).map(|_| unique_file_token()).collect();
    assert_eq!(tokens.len(), 64);
}
