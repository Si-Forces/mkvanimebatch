//! Compare the subtitle preview with the resolver used by Remux.

mod common;

use std::fs;
use std::path::Path;

use mkv_core::assets::{AssetResolver, MatchedSubtitles, SubIndex};
use mkv_core::domain::ancestor_dirs;
use mkv_core::manifest::generate_inspection_manifest;
use mkv_core::scan::{create_parsed_file, ScanCache};
use tempfile::tempdir;

fn discover(dir: &Path, root: &Path) -> AssetResolver {
    AssetResolver::discover(&ancestor_dirs(dir, root), None, &mut ScanCache::default())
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
        resolver.resolve_for(&ep1, None, None, None).subtitle_file,
        Some(sub_ep1)
    );
    assert_eq!(
        index.match_episode("Show - 01.mkv", "."),
        MatchedSubtitles {
            unnumbered: false,
            same: Some("Show - 01.ass".into()),
            ancestor: None,
        }
    );

    for (video, name) in [(&ep2, "Show - 02.mkv"), (&ep3, "Show - 03.mkv")] {
        assert_eq!(
            resolver.resolve_for(video, None, None, None).subtitle_file,
            None
        );
        assert_eq!(index.match_episode(name, "."), MatchedSubtitles::default());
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
        resolver.resolve_for(&ep1, None, None, None).subtitle_file,
        Some(local_ep1)
    );
    assert_eq!(
        index.match_episode("Show - 01.mkv", "Show/Season 1"),
        MatchedSubtitles {
            unnumbered: false,
            same: Some("Show/Season 1/Show - 01.eng.srt".into()),
            ancestor: Some("Show/Show - 01.eng.ass".into()),
        }
    );

    // Ep 02: nearest ancestor (Show) beats grandparent (root) despite language difference.
    assert_eq!(
        resolver.resolve_for(&ep2, None, None, None).subtitle_file,
        Some(parent_ep2)
    );
    assert_eq!(
        index.match_episode("Show - 02.mkv", "Show/Season 1"),
        MatchedSubtitles {
            unnumbered: false,
            same: None,
            ancestor: Some("Show/Show - 02.eng.ass".into()),
        }
    );

    // Ep 03: falls back to grandparent when neither same-folder nor parent matches.
    assert_eq!(
        resolver.resolve_for(&ep3, None, None, None).subtitle_file,
        Some(gp_ep3)
    );
    assert_eq!(
        index.match_episode("Show - 03.mkv", "Show/Season 1"),
        MatchedSubtitles {
            unnumbered: false,
            same: None,
            ancestor: Some("Show - 03.ass".into()),
        }
    );

    // Empty release key (e.g. job-only row) produces no external matches.
    assert_eq!(
        index.match_episode("Show - 01.mkv", ""),
        MatchedSubtitles::default()
    );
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
            resolver.resolve_for(&video, None, None, None).subtitle_file,
            expected_path,
            "AssetResolver mismatch for {video_name}"
        );
        assert_eq!(
            index.match_episode(video_name, "Season 1"),
            MatchedSubtitles {
                unnumbered: video_name == "Movie.mkv",
                same: expected_name.map(|name| format!("Season 1/{name}")),
                ancestor: None,
            },
            "SubIndex::match_episode mismatch for {video_name}"
        );
    }

    // Mismatched season with no open-season subtitle produces no match.
    let s1_only = SubIndex::from_candidates(["Season 1/Show - S01E01.ass"]);
    assert_eq!(
        s1_only.match_episode("Show - S02E01.mkv", "Season 1"),
        MatchedSubtitles::default()
    );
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
    let preview = index.match_episode(&item.name, &item.release);
    let resolved =
        discover(&season, root).resolve_for(&create_parsed_file(video), None, None, None);

    assert_eq!(resolved.subtitle_file, Some(season.join("[A] 86 - 01.srt")));
    assert_eq!(preview.same.as_deref(), Some("Season 1/[A] 86 - 01.srt"));
}
