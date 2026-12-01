# File size and split triggers

Long files are harder to review and easier to make worse by accident. These caps are guidance until a hook enforces them.

## Caps

| Extension | Soft | Hard |
| --- | ---: | ---: |
| `.rs` | 500 lines | 800 lines |

Tests, generated files, lockfiles, and `target/**` are exempt.

## Meaning

- Soft cap: plan a split the next time the file gets structural work.
- Hard cap: split before adding substantial new behavior.

## Split patterns

- Move related logic into a module with one clear owner. A file that mixes view code with state usually splits along that line.
- Move portable logic into `crates/core`, not into a view file.
- Move filesystem calls into `crates/fs`.
- Keep `mod.rs` and `lib.rs` as routing surfaces, not dumping grounds.
- Move Windows-only logic into a platform crate once the port starts.

## Avoid

- Do not split by line count alone.
- Do not create one-import wrappers just to dodge a cap.
- Do not keep old files around "for reference."
- Do not add a new oversized file and call it legacy.
