# Context Map

## Contexts

- [Media Engine](./crates/mkv-core/CONTEXT.md) — parses, indexes, scores, probes, and executes anime fansub batch remuxing and extraction (`crates/mkv-core`, CLI adapter in `crates/mkv-cli`).
- [Desktop Application](./desktop-slint/CONTEXT.md) — manages desktop GUI state and presentation: toolkit-agnostic `crates/mkv-desktop-core` ([ADR-0016](./docs/adr/0016-toolkit-agnostic-desktop-core.md)) plus the native Slint host `desktop-slint` ([ADR-0017](./docs/adr/0017-slint-native-desktop-host-and-packaging.md)).

## Relationship

- **Desktop Application → Media Engine**: imports `mkv-core` in-process, submits `BatchRequest` (with `LanguagePreferences` and optional `TrackAssignment` overrides), preset queries (`PresetProfile`), and subtitle preview queries (`SubIndex` for episode matches and `inspect_assets_subtitles` for the assets directory), and consumes `InspectionManifest`, `BatchItemInfo`, `ItemOutcome`, `JobEvent`, and `LogLine` channels. Desktop Core owns `JobSnapshot` reduction and settles any open batch item on termination (Item Settlement).
