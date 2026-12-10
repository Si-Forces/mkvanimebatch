# 0018. Check Home Identities Before Publishing Through Supported Workflows

> **Status**: Superseded by #298
> **Date**: 2026-11-16

The repository-owned PR publishing command this decision required has been removed. Git hooks, `jj gate` and `jj gpush` still run `scripts/hooks/home-path.sh` on commits and pushes; PR bodies, issues and comments are checked by hand with `home-path.sh --text` before `gh` sends them (`AGENTS.md`, Guardrails). Full text: [v2.0.0-rc.1](https://github.com/Si-Forces/mkvanimebatch/blob/v2.0.0-rc.1/docs/adr/0018-home-path-publication-checks.md).
