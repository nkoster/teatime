---
name: teatime-migrate
description: Preview and apply a migration from tmux, Ghostty, or Herd (Herdr) configuration into Teatime.
---

1. Locate the user's source file, or let Teatime resolve its default. Run `teatime --json config migrate SOURCE --dry-run` with `SOURCE` set to `tmux`, `ghostty`, or `herd`. Use `--file PATH` for an explicit source.
2. Review the migration entries and effective configuration. Surface skipped directives and settings that `init.lua` overrides. Use `teatime --json config show` when you need the current effective settings for comparison.
3. When the user requests the actual import, repeat the migration with the same source and path, omitting `--dry-run`. Verify with `teatime --json config validate` and inspect the resulting effective settings.
