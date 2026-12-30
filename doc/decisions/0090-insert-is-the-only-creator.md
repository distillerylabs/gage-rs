# ADR-0090: `insert` is the only command that creates an entry

- Status: Accepted
- Origin: Fold generate into insert as -g/--generate ([#309](https://github.com/distillerylabs/gage-rs/issues/309))

## Context

`gage generate` was `insert` with a random value, as a second command with
its own flags. The two drifted: a generated entry could not be given fields
or opened in `$EDITOR` when it was created, and closing that gap would have
meant copying `insert`'s flags one at a time.

## Decision

**Where a new entry's value comes from is a flag on `insert`, not a
command.** `-g`/`--generate` draws it, beside the prompt, `-m`,
`--value-stdin` and `-e`. A later source is another flag.

- **`generate` is removed, with no alias or pointer.** gage is pre-1.0, and
  a minor release may break the CLI contract
  ([ADR-0058](0058-release-and-versioning.md)).
- **`-l`, `--no-symbols`, `-c` and `-q` are refused without `-g`**, rather
  than ignored. Each also conflicts with `-m` and `--value-stdin`: clap
  waives a `requires` whose target conflicts with an argument that is
  present, so `requires` alone would let `insert -m -c` drop the `-c`.
- **`-g -e` saves an unchanged file.** A plain `-e` aborts on one because
  there is nothing to save; here there is a generated value. Clearing the
  value, or an editor that exits with an error, aborts.
- **`-c` and `-q` deliver the value as saved.** A value `-q` can't draw is
  refused before the write, so a failed command never leaves a new secret in
  the vault.

## Consequences

Scripts that call `gage generate` fail with exit `2` and need
`gage insert -g`. The confirmation reads `inserted`, not `generated`.

`-g -e` shows the generated value in the editor and puts it in the scratch
file, under the same handling as any other edit
([ADR-0036](0036-editor.md), [ADR-0070](0070-edit-scratch-signals.md)).
