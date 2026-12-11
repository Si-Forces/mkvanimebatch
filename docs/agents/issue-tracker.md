# Issue tracker: GitHub

Issues and PRs live on GitHub. Use the `gh` CLI (it infers the repository from `git remote -v`).

## Conventions

- **Create an issue**: `gh issue create --title "..." --body "..."` (use a heredoc for multi-line bodies).
- **Read an issue**: `gh issue view <number> --comments`.
- **List issues**: `gh issue list --state open --json number,title,labels`.
- **Comment / label / close**: `gh issue comment <number> --body "..."`, `gh issue edit <number> --add-label "..."`, `gh issue close <number> --comment "..."`.
- **Create / update a PR**: `gh pr create --title "..." --body "..."` / `gh pr edit <number> --body "..."`. Keep local home paths out of PR bodies and commit messages: check a body with `scripts/hooks/home-path.sh --text pr-body < body.md` first.
