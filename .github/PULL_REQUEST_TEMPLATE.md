## Problem

<!-- What problem does this change solve? Link the related issue when one exists. -->

## Change

<!-- What did you change, and why this approach? -->

## Checks run

<!-- Paste the results. See CONTRIBUTING.md for the full list. -->

- [ ] `cargo fmt --all --check`
- [ ] `cargo check --workspace --all-targets --locked`
- [ ] `cargo clippy --workspace --all-targets --locked -- -D warnings`
- [ ] `cargo test --workspace --locked`
- [ ] `cargo doc --no-deps --workspace --locked`
- [ ] `cargo deny check`

## Compatibility

<!-- For changes to MongoDB commands or driver behavior, describe the wire-level effect. -->

## Performance

<!-- For performance changes, include the benchmark command, workload, and result. -->

## Known limits or follow-up

<!-- Anything deliberately out of scope, or work that should follow this change. -->
