//! Compare the subtitle preview with the resolver used by Remux.

mod common;

use std::fs;
use std::path::Path;

use mkv_core::assets::{inspect_assets_subtitles, AssetResolver, SubIndex, SubtitleSource};
use mkv_core::domain::ancestor_dirs;
use mkv_core::manifest::generate_inspection_manifest;
use mkv_core::scan::{create_parsed_file, ScanCache};
use tempfile::tempdir;

fn discover(dir: &Path, root: &Path) -> AssetResolver {
    AssetResolver::discover(&ancestor_dirs(dir, root), None, &mut ScanCache::default())
}

fn sources(index: &SubIndex, name: &str, release: &str) -> Vec<SubtitleSource> {
    index
        .match_episode(name, release, &[], None, None)
        .candidates
        .into_iter()
        .map(|m| m.source)
        .collect()
}

#[test]
fn test_sub_index_match_episode_root_release_matches_asset_resolver() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let sub_ep1 = root.join("Show - 01.ass");
    fs::write(&sub_ep1, b"[Script Info]\n").unwrap();

    let ep1 = create_parsed_file(root.join("Show - 01.mkv"));
    let ep2 = create_parsed_file(root.join("Show - 02.mkv"));
    let ep3 = create_parsed_file(root.join("Show - 03.mkv"));

    let resolver = discover(root, root);
    let index = SubIndex::from_candidates(["Show - 01.ass"]);

    assert_eq!(
        resolver
            .resolve_for(&ep1, None, None, None, None)
            .subtitle_file,
        Some(sub_ep1)
    );
    assert_eq!(
        sources(&index, "Show - 01.mkv", "."),
        [SubtitleSource::Same("Show - 01.ass".into())]
    );

    for (video, name) in [(&ep2, "Show - 02.mkv"), (&ep3, "Show - 03.mkv")] {
        assert_eq!(
            resolver
                .resolve_for(video, None, None, None, None)
                .subtitle_file,
            None
        );
        assert_eq!(sources(&index, name, "."), vec![]);
    }
}

#[test]
fn test_sub_index_match_episode_nested_release_and_ancestor_distance_parity() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let show = root.join("Show");
    let season = show.join("Season 1");
    fs::create_dir_all(&season).unwrap();

    // Multi-level layout: grandparent (root) has .ind.ass, parent (Show) has .eng.ass,
    // same-folder (Show/Season 1) has .eng.srt. Nearest tier must win at each level.
    let gp_ep1 = root.join("Show - 01.ind.ass");
    let parent_ep1 = show.join("Show - 01.eng.ass");
    let local_ep1 = season.join("Show - 01.eng.srt");
    let gp_ep2 = root.join("Show - 02.ind.ass");
    let parent_ep2 = show.join("Show - 02.eng.ass");
    let gp_ep3 = root.join("Show - 03.ass");
    for path in [
        &gp_ep1,
        &parent_ep1,
        &local_ep1,
        &gp_ep2,
        &parent_ep2,
        &gp_ep3,
    ] {
        fs::write(path, b"[Script Info]\n").unwrap();
    }

    let resolver = discover(&season, root);
    let index = SubIndex::from_candidates([
        "Show - 01.ind.ass",
        "Show - 02.ind.ass",
        "Show - 03.ass",
        "Show/Season 1/Show - 01.eng.srt",
        "Show/Show - 01.eng.ass",
        "Show/Show - 02.eng.ass",
    ]);

    let ep1 = create_parsed_file(season.join("Show - 01.mkv"));
    let ep2 = create_parsed_file(season.join("Show - 02.mkv"));
    let ep3 = create_parsed_file(season.join("Show - 03.mkv"));

    // Ep 01: same-folder wins for AssetResolver; preview reports both same and nearest ancestor.
    assert_eq!(
        resolver
            .resolve_for(&ep1, None, None, None, None)
            .subtitle_file,
        Some(local_ep1)
    );
    assert_eq!(
        sources(&index, "Show - 01.mkv", "Show/Season 1"),
        [
            SubtitleSource::Same(Path::new("Show").join("Season 1").join("Show - 01.eng.srt")),
            SubtitleSource::Ancestor(Path::new("Show").join("Show - 01.eng.ass"))
        ]
    );

    // Ep 02: nearest ancestor (Show) beats grandparent (root) despite language difference.
    assert_eq!(
        resolver
            .resolve_for(&ep2, None, None, None, None)
            .subtitle_file,
        Some(parent_ep2)
    );
    assert_eq!(
        sources(&index, "Show - 02.mkv", "Show/Season 1"),
        [SubtitleSource::Ancestor(
            Path::new("Show").join("Show - 02.eng.ass")
        )]
    );

    // Ep 03: falls back to grandparent when neither same-folder nor parent matches.
    assert_eq!(
        resolver
            .resolve_for(&ep3, None, None, None, None)
            .subtitle_file,
        Some(gp_ep3)
    );
    assert_eq!(
        sources(&index, "Show - 03.mkv", "Show/Season 1"),
        [SubtitleSource::Ancestor("Show - 03.ass".into())]
    );

    // Empty release key (e.g. job-only row) produces no external matches.
    assert_eq!(sources(&index, "Show - 01.mkv", ""), vec![]);
}

#[test]
fn test_sub_index_match_episode_ranking_seasons_types_and_unnumbered_parity() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let season = root.join("Season 1");
    fs::create_dir_all(&season).unwrap();

    let files = [
        // Exact season beats open season; mismatched season never matches.
        "Show - 01.ind.ass",
        "Show - S02E01.eng.srt",
        // Dual-language & format ranking for ep 02: .ind.ass beats .eng.ass and .ind.srt.
        "Show - 02.eng.ass",
        "Show - 02.ind.ass",
        "Show - 02.ind.srt",
        // Dialogue keyword beats plain; shorter filename breaks remaining ties.
        "Show - 03.ass",
        "Show - 03 [LongGroup] dialogue.ass",
        "Show - 03 dialogue.ass",
        // Special episode types isolated from regular episodes.
        "Show - 01.5.ass",
        "Show OVA 01.ass",
        "Show SP01.ass",
        "Show S01P02.ass",
    ];
    for name in files {
        fs::write(season.join(name), b"[Script Info]\n").unwrap();
    }

    let resolver = discover(&season, root);
    let candidates: Vec<String> = files
        .iter()
        .map(|name| format!("Season 1/{name}"))
        .collect();
    let index = SubIndex::from_candidates(&candidates);

    let cases: &[(&str, Option<&str>)] = &[
        // S02E01 picks exact season over open-season .ind.ass.
        ("Show - S02E01.mkv", Some("Show - S02E01.eng.srt")),
        // S01E01 matches open-season .ind.ass, never S02E01.
        ("Show - S01E01.mkv", Some("Show - 01.ind.ass")),
        // Ep 02 picks .ind.ass over .eng.ass and .ind.srt.
        ("Show - 02.mkv", Some("Show - 02.ind.ass")),
        // Ep 03 picks shorter dialogue file.
        ("Show - 03.mkv", Some("Show - 03 dialogue.ass")),
        // Fractional, OVA, Special, Part stay isolated to their own episode type.
        ("Show - 01.5.mkv", Some("Show - 01.5.ass")),
        ("Show OVA 01.mkv", Some("Show OVA 01.ass")),
        ("Show SP01.mkv", Some("Show SP01.ass")),
        ("Show S01P02.mkv", Some("Show S01P02.ass")),
        // An Unnumbered Video matches no external subtitle.
        ("Movie.mkv", None),
    ];

    for &(video_name, expected_name) in cases {
        let video = create_parsed_file(season.join(video_name));
        let expected_path = expected_name.map(|name| season.join(name));
        assert_eq!(
            resolver
                .resolve_for(&video, None, None, None, None)
                .subtitle_file,
            expected_path,
            "AssetResolver mismatch for {video_name}"
        );
        let preview = index.match_episode(video_name, "Season 1", &[], None, None);
        assert_eq!(preview.unnumbered, video_name == "Movie.mkv");
        assert_eq!(
            preview.selected().map(|m| m.source.clone()),
            expected_name.map(|name| SubtitleSource::Same(Path::new("Season 1").join(name))),
            "SubIndex::match_episode mismatch for {video_name}"
        );
    }

    // Mismatched season with no open-season subtitle produces no match.
    let s1_only = SubIndex::from_candidates(["Season 1/Show - S01E01.ass"]);
    assert_eq!(sources(&s1_only, "Show - S02E01.mkv", "Season 1"), vec![]);
}

#[tokio::test]
async fn test_manifest_preview_breaks_ties_in_filename_order() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let season = root.join("Season 1");
    fs::create_dir(&season).unwrap();
    let video = season.join("86 - 01.mkv");
    fs::write(&video, b"video").unwrap();
    let cache = common::seeded_cache(root, &[&video], &common::video_metadata("AAC"));

    // These names tie on byte length and all higher priorities. The full-width digits
    // sort differently when the directory prefix is part of the natural sort key.
    for name in ["８６ - 01.srt", "[A] 86 - 01.srt"] {
        fs::write(
            season.join(name),
            b"1\n00:00:00,000 --> 00:00:00,900\nHello\n",
        )
        .unwrap();
    }
    let manifest = generate_inspection_manifest(root, Some(cache), None)
        .await
        .unwrap();
    let item = &manifest.items[0];
    let index = SubIndex::from_candidates(&manifest.subtitle_candidates[&item.release]);
    let preview = sources(&index, &item.name, &item.release);
    let resolved =
        discover(&season, root).resolve_for(&create_parsed_file(video), None, None, None, None);

    assert_eq!(resolved.subtitle_file, Some(season.join("[A] 86 - 01.srt")));
    assert_eq!(
        preview,
        [SubtitleSource::Same(
            Path::new("Season 1").join("[A] 86 - 01.srt")
        )]
    );
}

#[tokio::test]
async fn language_priority_agrees_across_preview_and_remux() {
    use mkv_core::domain::{MkvTrack, TrackProperties};
    use mkv_core::scan::{InspectedVideo, MkvmergeMetadata};

    let tmp = tempdir().unwrap();
    let input = tmp.path().join("input");
    let release = input.join("Show").join("Season 1");
    let assets = tmp.path().join("assets");
    let mirrored = assets.join("Show").join("Season 1");
    fs::create_dir_all(&release).unwrap();
    fs::create_dir_all(&mirrored).unwrap();
    for name in [
        "Show S01E01.jpn.ass",
        "Show 01.eng.srt",
        "Show 02.jpn.ass",
        "Show 03.jpn.ass",
        "Show 04.jpn.ass",
        "Show 05.eng.srt",
        "Show 06.es-419.srt",
        "Show 07 Signs.eng.ass",
        "Show 07 Dialogue.en-GB.ass",
        "Show S02E08.eng.ass",
        "Show S01E08.jpn.ass",
    ] {
        fs::write(release.join(name), b"").unwrap();
    }
    fs::write(input.join("Show").join("Show 03.jpn.ass"), b"").unwrap();
    fs::write(input.join("Show 03.eng.ass"), b"").unwrap();
    fs::write(mirrored.join("Show 04.jpn.ass"), b"").unwrap();
    fs::write(assets.join("Show").join("Show 04.en-GB.ass"), b"").unwrap();
    let embedded = MkvTrack {
        id: Some(2),
        track_type: "subtitles".into(),
        codec: None,
        properties: TrackProperties {
            language: Some("eng".into()),
            codec_id: Some("S_TEXT/ASS".into()),
            ..Default::default()
        },
    };
    let resolver = AssetResolver::discover(
        &ancestor_dirs(&release, &input),
        Some(&mirrored),
        &mut ScanCache::default(),
    );
    let key = "Show/Season 1";
    let fallback = inspect_assets_subtitles(assets.clone(), vec![key.into()]).await;
    let file = release.join("Show 01.mkv");
    fs::write(&file, b"video").unwrap();
    let cache = common::seeded_cache(&input, &[&file], &common::video_metadata("AAC"));
    let manifest = generate_inspection_manifest(&input, Some(cache), None)
        .await
        .unwrap();
    let index = SubIndex::from_candidates(&manifest.subtitle_candidates[key]);
    for (episode, has_embedded, preferred, expected) in [
        ("S01E01", false, Some("eng"), Some("Show 01.eng.srt")),
        ("02", true, None, Some("Show 02.jpn.ass")),
        ("02", true, Some("eng"), None),
        ("03", false, Some("eng"), Some("Show 03.eng.ass")),
        ("04", false, Some("eng"), Some("Show 04.en-GB.ass")),
        ("05", true, Some("eng"), Some("Show 05.eng.srt")),
        ("06", false, Some("spa"), Some("Show 06.es-419.srt")),
        ("07", false, None, Some("Show 07 Dialogue.en-GB.ass")),
        ("07", false, Some("eng"), Some("Show 07 Dialogue.en-GB.ass")),
        ("S01E08", false, Some("eng"), Some("Show S01E08.jpn.ass")),
        ("419", false, Some("spa"), None),
    ] {
        let name = format!("Show {episode}.mkv");
        let video = create_parsed_file(release.join(&name));
        let inspected = InspectedVideo::new(MkvmergeMetadata {
            tracks: has_embedded.then(|| embedded.clone()).into_iter().collect(),
            ..Default::default()
        });
        let preview = index.match_episode(
            &name,
            key,
            inspected.tracks(),
            fallback.get(key).map(AsRef::as_ref),
            preferred,
        );
        let output = resolver.resolve_for(&video, Some(&inspected), None, None, preferred);
        assert_eq!(
            output
                .subtitle_file
                .as_deref()
                .and_then(Path::file_name)
                .and_then(|n| n.to_str()),
            expected,
            "{name}"
        );
        if let Some(selected) = preview.selected() {
            assert_eq!(output.subtitle_lang, selected.language);
        }
        match preview.selected().map(|s| &s.source) {
            Some(SubtitleSource::Embedded(2)) => assert_eq!(output.embedded_sub_id, Some(2)),
            Some(
                SubtitleSource::Same(path)
                | SubtitleSource::Ancestor(path)
                | SubtitleSource::Assets(path),
            ) => {
                assert_eq!(output.subtitle_file, Some(input.join(path)));
            }
            None => assert!(!output.matched_subtitle && episode == "419"),
            other => panic!("unexpected {other:?}"),
        }
    }
}

#[tokio::test]
async fn invalid_assets_dir_does_not_match_parent_subtitles_in_preview_or_remux() {
    let tmp = tempdir().unwrap();
    let parent = tmp.path().join("assets");
    fs::create_dir_all(&parent).unwrap();
    let sub = parent.join("Show 01.eng.srt");
    fs::write(&sub, b"").unwrap();

    for invalid in [parent.join("missing"), sub] {
        let resolver = AssetResolver::discover(&[], Some(&invalid), &mut ScanCache::default());
        let output = resolver.resolve_for(
            &create_parsed_file("Show 01.mkv"),
            None,
            None,
            None,
            Some("eng"),
        );
        let fallback = inspect_assets_subtitles(invalid, vec![".".into()]).await;
        assert!(fallback.is_empty());
        let preview = SubIndex::new().match_episode(
            "Show 01.mkv",
            ".",
            &[],
            fallback.get(".").map(AsRef::as_ref),
            Some("eng"),
        );
        assert_eq!(preview.selected(), None);
        assert_eq!(output.matched_subtitle, preview.selected().is_some());
    }
}
