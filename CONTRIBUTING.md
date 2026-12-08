# Contributing

Voidview is licensed under [GPL-3.0-only](LICENSE), and contributions are accepted under the same
license. Report security issues privately as described in [SECURITY.md](SECURITY.md).

## Building and checking

The toolchain is pinned in `rust-toolchain.toml`, so `rustup` installs the right one on first
build. Run `cargo xtask ci` for the full set of checks, or `cargo xtask ci <step>` for one, such
as `fmt`, `clippy` or `test`. `git config core.hooksPath .githooks` enables the pre-push hook,
which scans for secrets with `gitleaks` and runs the checks affected by a push to `main`.

Tests never use your live desktop session, attach to a running Warframe or call authenticated
warframe.market endpoints; they use headless compositors, fixtures and mock servers. Scrub player
names, account IDs and tokens from any fixture or screenshot you add.

## Commit messages

Use `type(scope): imperative summary` for commits and squash merges. Keep the
type and scope lowercase. Aim for 72 characters or fewer in the subject and
omit the trailing period.

| Type | Use it for |
| --- | --- |
| `feat` | New or expanded product behavior |
| `fix` | Corrections to existing product behavior, including the shipped installer |
| `perf` | Runtime changes that reduce latency, CPU use, or memory use |
| `refactor` | Code restructuring that preserves behavior |
| `test` | Tests and fixtures added or changed on their own |
| `docs` | Documentation and contribution guidance |
| `ci` | Automated checks, workflow routing, and CI runner setup |
| `tooling` | Local development commands, scripts, and Git hooks |
| `deps` | Dependency updates and dependency-policy changes |
| `release` | Version bumps, release artifact assembly, and publication |
| `revert` | Reverting a commit. Include its SHA in the body |

Use the owning Cargo package name for crate changes, such as `ui`, `runtime`,
`capture-wayland`, `warframe-market`, or `xtask`. For changes outside a crate,
use `github` for workflow files, `packaging` for installers and package files,
`hooks` for `.githooks/`, and `repo` for root documentation, attribution, and
project rules. Use `workspace` for shared Cargo configuration or a change that
spans crates without a clear owner.

Pick the type by the purpose of the commit. A test routing change in `xtask`
is `ci(xtask)`, while a local diagnostic command is `tooling(xtask)`. Keep each
commit focused on one change. Include its regression tests, supporting crate
changes, and lockfile updates in the same commit when they serve that change.
Use the owning crate as the scope and mention supporting crates in the body
when they matter to the review. Split independently reviewable changes.

```text
feat(ui): add a filter for vaulted relics
fix(capture-wayland): recover after a capture session closes
ci(github): cache Ubuntu build dependencies
docs(repo): document the commit message convention
tooling(xtask): add a model cache diagnostic
deps(workspace): update shared Slint dependencies
```

After a blank line, use the body for rationale, trade-offs, or migration notes
when they matter. Git-generated merge commits may keep their default subject.
Fold temporary fixup commits into the final commit before landing the change.

## Releasing (maintainers)

In-app updates only trust a `windows-update.json` or `linux-update.json` that carries a
[minisign](https://jedisct1.github.io/minisign/) signature from a maintainer key. The secret
key never touches CI: CI builds a release draft, and the maintainer signs and publishes it
locally.

1. Once: run `cargo xtask release keygen`. It prompts for a password, writes the secret key
   to `~/.config/voidview/update-signing.key` (mode 0600) and appends the public key to
   `packaging/keys/update-signing.pub`. Back up the secret key offline and commit the public
   key. The file holds at most two keys, so a key can be rotated: add the new key, release,
   then retire the old one. Tagged release builds fail while the file has no valid key.
2. Per release: `cargo xtask release bump`, `cargo xtask release tag`, then push the tag.
   CI creates the draft. Commits and tags must be SSH-signed: set
   `git config commit.gpgsign true`, `git config tag.gpgsign true`, `git config gpg.format ssh`
   and `user.signingkey`. `release tag` and `release sign` check, with `git verify-commit` and
   `git verify-tag`, that every commit since the previous `v*` release tag and the tag itself are
   signed by a key in `packaging/keys/allowed-signers`, and list any offending commits. Add new
   signing keys to that file in a reviewed commit. If there is no previous release tag, only
   the tag commit is checked.
3. Run `cargo xtask release sign --tag vX.Y.Z` from a checkout that has the tag. It downloads
   every release file, recomputes the SHA-256 digests locally against `SHA256SUMS` and the
   manifests, and requires a `gh attestation verify` build-provenance check of each file
   against the release workflow, the tag and your local tag commit. Only then does it sign
   and upload `windows-update.json.minisig`, `linux-update.json.minisig` and `SHA256SUMS.minisig`.
4. Run `cargo xtask release publish --tag vX.Y.Z` (add `--prerelease` for a pre-release). It
   refuses unless all three signatures verify against the keys committed at the tag. Publish stable
   releases without `--prerelease` so `releases/latest` serves updates.

To run `release sign` unattended, keep the key password in the desktop Secret Service keyring:
generate the key with `cargo xtask release keygen --keyring`, or store an existing password
with `secret-tool store --label 'Voidview update signing key' service voidview credential
update-signing`. `release sign` then tries `VOIDVIEW_SIGNING_PASSWORD` (tests and automation),
the keyring, and a terminal prompt, in that order. Anything running in your unlocked desktop
session can read the keyring entry, so use it only on a machine you trust.

Build-provenance attestations require a public repository, so signed releases do too. A
private pre-release can be published unsigned with plain `gh release edit --draft=false
--prerelease`; it offers no updates.

The app embeds the public keys at build time. When the signature is missing or does not
verify, **About** shows "Update could not be verified." and nothing is downloaded. The
fallback to GitHub is used only when the first feed cannot be reached or answers with an error
status; a signature or policy rejection never falls back.
