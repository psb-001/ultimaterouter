## Summary

<!-- Describe what this PR changes and why. Link architecture context or design notes if relevant. -->

## Type of Change

- [ ] Bug fix (non-breaking change fixing an issue)
- [ ] New feature (non-breaking change adding capability)
- [ ] Provider or Coding Agent catalog addition (`ur-providers` / `ur-agents`)
- [ ] Protocol translator, thinking emitter, token saver, or routing change
- [ ] UI / UX change (`ur-desktop` Rune GPU studio or embedded `/ui` Web Console)
- [ ] Documentation or governance update
- [ ] Refactor, performance improvement, or build/CI chore
- [ ] Breaking change (explain migration impact below)

## Related Issue

<!-- Use `Closes #123` or `Refs #123` so GitHub links and closes the issue automatically. -->
Closes #

## Affected Crates

- [ ] `ur-core`
- [ ] `ur-providers`
- [ ] `ur-storage`
- [ ] `ur-translators`
- [ ] `ur-routing`
- [ ] `ur-agents`
- [ ] `ur-gateway` (incl. `/ui` Web Console)
- [ ] `ur-cli`
- [ ] `ur-desktop`

## Testing & Verification

- [ ] `cargo fmt --all -- --check` passes cleanly
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` passes with zero warnings
- [ ] `RUSTFLAGS="-D warnings" cargo test --workspace` passes with all tests green
- [ ] Added or updated unit/integration tests covering the changes
- [ ] Verified no API keys, OAuth tokens, `.master.key`, or unredacted secrets are committed or logged

### UI / Desktop Visual Verification (Required for `ur-desktop` or `/ui` PRs)

- [ ] Verified layout & unique keys via `cargo run -p ur-desktop -- --scene <scene> --tree /tmp/tree.json --size 1440x900`
- [ ] Captured and inspected headless Rune `--snap` PNGs in **both Light and Dark themes** (`--theme light` and `--theme dark`, `--scale 2`)
- [ ] Confirmed compliance with Cloudflare Kumo tokens (weights `400`/`500`/`600`, `tabular(...)` numerals, Cobalt vs Orange split) and Emil Kowalski motion rules (no `ease-in`, `bounce: 0.0`, `reduced_motion` support)
- [ ] Attached before/after screenshots below (if visual changes apply)

<!--
Example verification commands:
cargo run -p ur-desktop -- --scene overview --snap /tmp/overview-light.png --theme light --size 1440x900 --scale 2
cargo run -p ur-desktop -- --scene overview --snap /tmp/overview-dark.png  --theme dark  --size 1440x900 --scale 2
-->

## Breaking Changes / Migration Notes

<!-- Leave blank or write "None" if there are no breaking changes. -->
None
