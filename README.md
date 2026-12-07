# Voidview

A Warframe companion for Linux and Windows. Track your collection, plan your next build and see relic rewards, Ducat prices and Riven rolls while you play.

Voidview is an unofficial fan-made tool and is not affiliated with Digital Extremes or warframe.market; see the [disclaimer](#disclaimer).

[Install](#install) · [Get started](#get-started) · [Disclaimer](#disclaimer) · [Contributing](#contributing)

![Voidview's Collection showing owned Warframes and their portraits](assets/screenshots/collection.webp)

## Features

- In **Collection and Foundry**, track mastery, browse recipes and see which materials you still need.
- With **Relics and Ducats**, plan relic runs, compare mission rewards and see prices at the Ducat kiosk.
- In **Rivens**, browse Riven data and compare rolls with an in-game overlay.
- With **Timers and trading**, follow Fissures and Arbitrations, compare prices and manage warframe.market orders.

<p align="center">
  <img src="assets/screenshots/foundry.webp" alt="Voidview Foundry showing primary weapon recipes and saved material quantities" width="49%">
  <img src="assets/screenshots/relics.webp" alt="Voidview relic browser showing owned relics, observed counts and their rewards" width="49%">
</p>

## Install

Voidview v0.2.0 is an alpha pre-release with x86-64 Linux and Windows downloads. Both include the recognition models needed for overlays. Catalogue portraits download as needed and are cached for offline use. The repository is private, so you need access to it to download from [Releases](https://github.com/xadips/voidview/releases). Each release also lists the matching source archive and `SHA256SUMS`, signed as `SHA256SUMS.minisig`. To verify the checksums, run `minisign -Vm SHA256SUMS -P <key>` with a public key from [`packaging/keys/update-signing.pub`](packaging/keys/update-signing.pub), then `sha256sum -c SHA256SUMS --ignore-missing`.

- On **Linux**, extract the GNU tarball and run `./install-release.sh` from the extracted directory. Open Voidview from your application menu. Linux requires glibc 2.35 or later and `libpipewire-0.3.so.0`. This user install updates itself: tagged builds check `updates.q22.my.id` (which redirects to GitHub Releases, with GitHub itself as the fallback) on startup, and when an update is available you choose **Update and restart** in **About**. The update is downloaded, checked against a maintainer signature and installed with the new release's own `install-release.sh`, so `current` and `previous` swap as they do for a manual install and `install-release.sh rollback` still works. While the repository is private the check cannot reach it and **About** shows that it could not check for updates; download new versions from Releases instead. Only an install made by `install-release.sh` updates this way; running Voidview from the extracted directory shows that updates need the installer.
- On **Windows**, extract the ZIP and open `voidview.exe`. For in-app updates, put the extracted directory at `%LOCALAPPDATA%\Programs\Voidview\app` and launch `voidview.exe` from there. Tagged builds check GitHub Releases on startup, but while the repository is private the check cannot reach it and **About** shows that it could not check for updates; download new versions from Releases instead. When an update is available, choose **Update and restart** in **About**. Keep personal files outside the `app` folder so updates can replace it as a unit. If the updated app fails to start and `app.previous` exists, move `app` aside and rename `app.previous` to `app`. Alpha builds are unsigned, so Windows SmartScreen may warn about an unknown publisher: choose **More info**, then **Run anyway**. Install the x64 Visual C++ runtime if needed. [Microsoft Visual C++ Redistributable](https://learn.microsoft.com/en-us/cpp/windows/latest-supported-vc-redist?view=msvc-170)

### Arch Linux

With `base-devel`, Git and access to the repository, build and install the development package with `makepkg`.
The package uses the checkout's committed HEAD, so commit any changes you want to build first.

```sh
git clone https://github.com/xadips/voidview.git
cd voidview/packaging/arch
makepkg -si
```

Rebuild after pulling new commits to upgrade. Remove the package with `sudo pacman -R voidview-git`. Packages, including a future AUR package or Flatpak, never replace themselves: **About** says that updates come from your package manager.

## Get started

Voidview is in development. It has read-only game access and no telemetry. Open **Settings** and confirm the access mode you want. Companion is active until you confirm a choice, and you can change modes later.

- **Companion** uses public data without observing the game.
- **Overlay** adds game log and screen capture access for overlays.
- **Full** adds read-only game memory access for live inventory and mastery information.

In Full mode, refresh inventory in **Collection** to see your holdings. For overlays, enable the relevant features in Settings. Use **Scan Screen** when you want to scan the current game screen. Link your account in **Market → My orders** to manage your orders.

<details>
<summary>Linux capture tips</summary>

KDE uses the Plasma ScreenCast portal and PipeWire. Niri 26.04 or later uses its GNOME ScreenCast portal backend. GNOME Wayland can scan an explicitly shared window. Sway 1.12 or later supports direct window capture, with fullscreen or borderless Warframe on one output.

On X11, Voidview detects the Warframe window automatically. Transparent overlays and **Scan Screen** require a compositing window manager. For Warframe running through Xwayland, launch with `VOIDVIEW_BACKEND=x11 voidview`.

</details>

## Disclaimer

Voidview is an unofficial fan-made tool. It is not affiliated with, endorsed by or sponsored by Digital Extremes or warframe.market. Warframe and related names are trademarks of Digital Extremes Ltd.

## Contributing

### Commit messages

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

### Releasing (maintainers)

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
   signing keys to that file in a reviewed commit. Existing history is unsigned, which is fine:
   v0.2.1 is the first tag, so with no previous tag only its tag commit is checked.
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

## License and attribution

Voidview is licensed under [GPL-3.0-only](LICENSE). See [NOTICE](NOTICE) for attribution and [THIRD_PARTY_NOTICES](THIRD_PARTY_NOTICES) for other sources. Voidview is unofficial and Warframe belongs to Digital Extremes.
