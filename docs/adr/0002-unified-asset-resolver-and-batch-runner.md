# 0002. Asset Resolver and Runner Architecture

> **Status**: Accepted (migrated to Rust by ADR-0005, ADR-0010, ADR-0011)
> **Date**: 2026-03-05
> **Context**: Media Engine Context

> [!NOTE]
> The asset resolution logic originally documented for `mkv_assets.py` has been migrated to pure Rust in `crates/mkv-core/src/assets.rs`. Runner execution was unified in `BatchPipeline` with `tokio::task::JoinSet` under ADR-0011.

## Context
`mkv_remux.py` and `mkv_extract.py` previously had asset resolution logic and discovery scattered across multiple ad-hoc helper functions and parameter-heavy tuple returns. We evaluated whether to combine asset resolution and merge execution loops into a unified multi-tool `BatchRunner`/`PipelineStrategy` framework.

## Decision
1. **AssetResolver in `mkv_assets.py`**: We consolidate all asset discovery, indexing, and resolution rules (subtitles, chapters, covers, fonts) into `AssetResolver`. It owns local directory inspection, multi-level parent directory traversal, explicit `--assets-dir` fallback chains, language/track type scoring, and embedded source fallback behind `resolve_for(video, metadata)`. With Automatic subtitle selection, adjacent subtitles take precedence over ancestor and external fallback subtitles. ADR-0004 describes how an explicit language preference changes this order.
2. **Decoupled Runners**: We reject / defer introducing an artificial `BatchRunner` / `PipelineStrategy` abstraction layer. `mkv_remux.py` and `mkv_extract.py` have distinct operational pipelines (transcoding, subtitle shifting, font transaction management, mkvmerge vs mkvextract command topologies). Each runner keeps its own explicit execution loop and collaborators.
