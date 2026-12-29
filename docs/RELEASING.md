# Releasing Drawen

Drawen uses Semantic Versioning because Cargo only understands semver. The
version lives once in the root `Cargo.toml`:

```toml
[workspace.package]
version = "1.0.0"
```

Every crate inherits it with `version.workspace = true`, and internal path
dependencies use a caret requirement (`version = "1.0", path = "../drawen-core"`)
so a patch release does not require editing twenty manifests. The one exception
is `drawen-ember` (library import name `ember`; the `ember` package name is
taken on crates.io by an unrelated project): it follows its own 0.x line
(`version = "0.2.0"`) independently of the Drawen 1.x family version.
`drawen-vulkan` depends on it with `version = "0.2"`.

## Why not calendar versioning

Calendar versions were considered and rejected. They are *representable* in
Cargo, but they are not *usable* as semver:

- `2026.11.15` parses as major 2026, minor 11, patch 15. Semver then treats a
  plain date change in the minor position as a new feature line and 2027 as a
  major (breaking) release. The numbers stop meaning what Cargo's resolver and
  `cargo-semver-checks` assume.
- `0.20261115.0` avoids a huge major, but under `0.x` every minor bump is an
  incompatible-change boundary, so each date would look like a breaking release.
- `0.2.0+20261115` build metadata is ignored by dependency resolution and by
  crates.io ordering, so it cannot distinguish two builds of the same version.

The date is therefore recorded where it does not fight the resolver: in the
`CHANGELOG.md` heading and in the annotated `vX.Y.Z` tag message.

## Version rules

| Change | Version |
| --- | --- |
| Bug fix or internal improvement | patch: `1.0.0 -> 1.0.1 -> 1.0.2` |
| Backwards-compatible feature or API addition | minor: `1.0.0 -> 1.1.0` |
| Breaking public API change | major: `1.x.y -> 2.0.0` |

Every merged feature is released as its own patch version; versions are not
batched until a large milestone. A breaking change is never shipped in a patch
release, even while the project is pre-1.0, because `^0.7` accepts `0.7.x` for
existing users. A milestone that batches many feature branches and contains a
breaking change bumps the minor position, as 0.3.0 did for the `Video` `const`
removals, the new `PseudoClass` variants, and the new default frame caps,
0.4.0 did for the widget property conversion and the `drawen-signals`
extraction, and 0.6.0 did for the required `Widget` downcast methods, the
`PseudoClass` `Copy` removal, and the `Row`/`Column` struct-kind change, and
0.7.0 did for the `ShapeCorners` display-command fields, the new `DssStyle`
and `Accessibility` fields, the exhaustive `DisplayCommand` and backend-error
variants, and the scalar text-selection indices.

Examples of breaking changes:

- changing a public function signature (`GpuRenderer::render` gained
  `&mut self` in 0.2.0);
- removing `const` from a public function (`drawen_widgets::Image::new` in
  0.2.0);
- removing, renaming, or changing the type of a public item;
- changing default behaviour that existing code depends on.

Adding a method, adding an enum variant behind `#[non_exhaustive]`, or adding an
optional feature is a patch release.

## Release checklist

Continuous integration runs this list on every push to `main` and every pull
request; see [`.github/workflows/ci.yml`](../.github/workflows/ci.yml). The jobs
to watch are `rustfmt`, `clippy`, `test` (Ubuntu, Windows, and macOS), and
`feature matrix`. Do not tag a release while one of them is red, and do not
treat the commands below as the gate: they exist to reproduce a CI failure on a
local machine.

1. `cargo fmt --all -- --check`
2. `cargo clippy --workspace --all-targets --all-features -- -D warnings`
3. `cargo test --workspace` and `cargo test --workspace --all-features`

   Run the second one on a machine that has the audio system libraries
   installed, so the optional `audio` and `director` paths are built too.

4. `cargo hack check -p drawen --no-dev-deps --feature-powerset --depth 2`

   CI installs `cargo-hack` for this. The command grows with the feature set, so
   a new feature is gated without editing the workflow. `--feature-powerset`
   already includes the no-default-features and default-features runs, so
   `--no-default-features` cannot be combined with it.

   The dependency graphs are asserted, not inspected. Two tests in
   `crates/drawen/tests/feature_gates.rs` run as part of `cargo test` and fail
   when `drawen --no-default-features` pulls `wgpu`, Servo, Symphonia, Paleo,
   `image`, or `cpal`; when the defaults stop enabling the renderers or media;
   or when the workspace resolves two `wgpu` versions.
5. Run semver checks for every published crate against the previous release:

   ```text
   cargo install cargo-semver-checks --locked
   git fetch --tags
   cargo semver-checks check-release --package cubex --baseline-rev v0.7.0
   cargo semver-checks check-release --package drawen-core --baseline-rev v0.7.0
   cargo semver-checks check-release --package drawen-render --baseline-rev v0.7.0
   cargo semver-checks check-release --package drawen-signals --baseline-rev v0.7.0
   cargo semver-checks check-release --package drawen-ui --baseline-rev v0.7.0
   cargo semver-checks check-release --package drawen-widgets --baseline-rev v0.7.0
   cargo semver-checks check-release --package drawen-wgpu --baseline-rev v0.7.0
   cargo semver-checks check-release --package drawen-vulkan --baseline-rev v0.7.0
   cargo semver-checks check-release --package drawen-software --baseline-rev v0.7.0
   cargo semver-checks check-release --package drawen-tasks --baseline-rev v0.7.0
   cargo semver-checks check-release --package drawen-sql --baseline-rev v0.7.0
   cargo semver-checks check-release --package drawen-sql-gluesql --baseline-rev v0.7.0
   cargo semver-checks check-release --package drawen-agent --baseline-rev v0.7.0
   cargo semver-checks check-release --package drawen-platform --baseline-rev v0.7.0
   cargo semver-checks check-release --package drawen-platform-winit --baseline-rev v0.7.0
   cargo semver-checks check-release --package drawen-workspace --baseline-rev v0.7.0
   cargo semver-checks check-release --package drawen-director --baseline-rev v0.7.0
   cargo semver-checks check-release --package drawen --baseline-rev v0.7.0
   cargo semver-checks check-release --package paleo --baseline-rev v0.7.0
   cargo semver-checks check-release --package paleo-h264 --baseline-rev v0.7.0
   cargo semver-checks check-release --package paleo-audio --baseline-rev v0.7.0
   cargo semver-checks check-release --package paleo-video --baseline-rev v0.7.0
   cargo semver-checks check-release --package paleo-hw --baseline-rev v0.7.0
   cargo semver-checks check-release --package paleo-player --baseline-rev v0.7.0
   cargo semver-checks check-release --package paleo-hevc --baseline-rev v0.7.0
   cargo semver-checks check-release --package paleo-vp9 --baseline-rev v0.7.0
   cargo semver-checks check-release --package paleo-av1 --baseline-rev v0.7.0
   ```

   The browser and Servo crates are checked on their native target. The
   commands use `v0.6.0` as the baseline for the next release; substitute the
   tag of the release being superseded. If no baseline tag exists yet (a crate
   first published in this release, such as `drawen-signals` and `cubex` in
   0.4.0, `drawen-vulkan` in 0.5.0, `drawen-sql` and
   `drawen-sql-gluesql` in 0.6.0, or `paleo-hw` in 0.7.0), skip the check for
   that crate or use
   `--baseline-root` against an unpacked previous release instead.
   `drawen-ember` follows its own 0.x line: check it against its own previous
   release, not against the Drawen family tags.

   When the release bumps the minor position under `0.x`, the tool treats the
   bump as incompatible and skips every lint (`260 skip`), because breaking
   changes are already permitted. To enumerate the breaking changes for the
   changelog's Breaking changes section, force `--release-type patch` so no
   lint is allowed to pass silently; the reported failures are exactly the
   list to document. The 0.3.0 through 0.6.0 Breaking changes sections were
   produced this way.

6. Update `CHANGELOG.md` under the new version with the release date.
7. `cargo update --workspace` to refresh `Cargo.lock`.
8. Commit `Release X.Y.Z`, then create an annotated tag whose message repeats
   the date and the changelog summary:

   ```text
   git tag -a v0.7.0 -m "Drawen 0.7.0 (2026-12-19)"
   ```

9. Publish in dependency order (core and render first, the facade last).
   `drawen-ember` is published on its own 0.1 line and must reach the index
   before `drawen-vulkan`, which depends on it; `paleo-hw` joins the family
   line in 0.7.0 and must reach the index before `paleo-video`, which
   depends on it optionally:

   ```text
   cargo publish -p drawen-core
   cargo publish -p drawen-render
   ...
   cargo publish -p drawen-ember
   cargo publish -p drawen-vulkan
   ...
   cargo publish -p drawen
   ```

   `drawen-agent` is the one exception to plain verification: its examples
   dev-depend on the `drawen` facade, which optionally depends back on
   `drawen-agent`, so neither crate can resolve the other from the index
   first, and even `--no-verify` still resolves dependencies while packaging.
   Publish `drawen-agent` just before the facade with the facade
   dev-dependency temporarily reduced to a path-only requirement (cargo
   strips path-only dev-dependencies from the packaged manifest):

   ```text
   # temporarily: drawen = { path = "../drawen", default-features = false, features = ["agent-serve"] }
   cargo publish -p drawen-agent --no-verify --allow-dirty
   git checkout -- crates/drawen-agent/Cargo.toml
   cargo publish -p drawen
   ```

   The packaged `drawen-agent` examples do not build standalone because the
   stripped dev-dependency is absent; the repository examples are unaffected,
   and the library itself is complete. The facade's verification build then
   compiles the whole published 0.7 graph from the registry, which is the
   final end-to-end check.

10. Create the GitHub release from the tag, or the repository sidebar keeps
    showing the previous version as Latest. Name it `Drawen X.Y.Z
    (YYYY-MM-DD)` and use the release's `CHANGELOG.md` section without its
    heading as the body, as 0.3.0 and 0.4.0 do. With the CLI:

    ```text
    gh release create v0.7.0 --title "Drawen 0.7.0 (2026-12-19)" --notes-file release_body.md
    ```

    Without `gh`, POST `/repos/<owner>/<repo>/releases` with `tag_name`,
    `name`, and `body`, reusing the stored git credential for authorization.

Do not publish a crate whose semver check reports an error. If the error is
unexpected, fix the API or bump the minor version; do not silence the check.

## Version history

| Version | Date | Summary |
| --- | --- | --- |
| 0.1.0 | 2026-11-14 | Initial published crate set |
| 0.2.0 | 2026-11-17 | GPU paint-order correctness, raster image pipelines, software fill rewrite, worker task boundary |
| 0.3.0 | 2026-11-25 | Overlay layer and widget families, extended DSS, multilingual fonts, presentation-aware ticking, multicodec Paleo player, variable-height lists and autocomplete |
| 0.4.0 | 2026-11-28 | Event-driven frames and local damage, property bindings and drawen-signals, agent bridge, experimental CubeX 3D layer, new input widgets, fourteen-page style showcase |
| 0.5.0 | 2026-12-01 | Ember Vulkan layer and drawen-vulkan executor (first published, ember on its own 0.1 line), GPU CubeX scenes, pixel-area glyph resampling, frugal-by-default caches and UI/render allocation cuts |
| 0.6.0 | 2026-12-10 | Stratagems and self-watching properties, typography and rich text (spans, links, icons, locales), subpixel glyph rasterization, native gradients, flex layout, drag-to-dock with floating windows and history, forty new widgets, SQL layer with the GlueSQL backend, system notifications |
| 0.7.0 | 2026-12-19 | Visual system (token scales, elevation shadows, per-corner radii and squircles, offscreen layers, motion contract, focus styles, the Ubuntu family), keyboard navigation and accessibility semantics, desktop color scheme with environment palettes, opt-in hardware video decode (paleo-hw), text-input editing and validation, interactive toasts, shared overlay scrollbar, discrete-animation frame sleeping |
| 1.0.0 | 2026-12-29 | Stable 1.0 API: single-crate `drawen::run` default window feature, thematic facade modules, `drawen::testing::TestHarness`, `#[non_exhaustive]` SemVer hardening, opaque `RunError`, `drawen-custom-widget`, `drawen-ipc`, `drawen-os`, `drawen::sql`, liquid glass and extended DSS, bundled font packs, CubeX PBR/shadows/particles/voxel upgrades, multi-window and OS capabilities, 20+ new widgets, `drawen-ember` 0.2.0 |
