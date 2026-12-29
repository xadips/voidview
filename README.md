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

Find x86-64 Linux and Windows downloads on [Releases](https://github.com/xadips/voidview/releases). Both include the recognition models needed for overlays. Catalogue portraits download as needed and are cached for offline use. Signed releases also provide the matching source archive, `SHA256SUMS` and its signature `SHA256SUMS.minisig`. To verify the checksums, run `minisign -Vm SHA256SUMS -P <key>` with a public key from [`packaging/keys/update-signing.pub`](packaging/keys/update-signing.pub), then `sha256sum -c SHA256SUMS --ignore-missing`.

- On **Linux**, extract the GNU tarball and run `./install-release.sh` from the extracted directory. Open Voidview from your application menu. Linux requires glibc 2.35 or later and `libpipewire-0.3.so.0`. This user install updates itself: tagged builds check `updates.q22.my.id` (which redirects to GitHub Releases, with GitHub itself as the fallback) on startup, and when an update is available you can choose **Update and restart** in the notification banner or **Settings**. The update is downloaded, checked against a maintainer signature and installed with the new release's own `install-release.sh`, so `current` and `previous` swap as they do for a manual install and `install-release.sh rollback` still works. Only an install made by `install-release.sh` updates this way; running Voidview from the extracted directory shows that updates need the installer.
- On **Windows**, run **Setup** for a per-user install. Open Voidview from Start or Windows Search. Select **Create a desktop shortcut** during setup if you want one. For a portable copy, extract the **Portable ZIP** wherever you like and run `voidview.exe`. Tagged builds check `updates.q22.my.id` on startup, with GitHub Releases as the fallback. **Update and restart** in **Settings** verifies the update and replaces the running executable at its current path. Run the new Setup or extract the full Portable ZIP if a release requires new bundled OCR models. Install the x64 Visual C++ runtime if needed. [Microsoft Visual C++ Redistributable](https://learn.microsoft.com/en-us/cpp/windows/latest-supported-vc-redist?view=msvc-170)

### Arch Linux

With `base-devel` and Git, build and install the development package with `makepkg`.
The package uses the checkout's committed HEAD, so commit any changes you want to build first.

```sh
git clone https://github.com/xadips/voidview.git
cd voidview/packaging/arch
makepkg -si
```

Rebuild after pulling new commits to upgrade. Remove the package with `sudo pacman -R voidview-git`. Packages, including a future AUR package or Flatpak, never replace themselves: **Settings** says that updates come from your package manager.

## Get started

Voidview is in development. It has read-only game access and no telemetry. Open **Settings** and confirm the access mode you want. Companion is active until you confirm a choice, and you can change modes later.

- **Companion** uses public data without observing the game.
- **Overlay** adds game log and screen capture access for overlays.
- **Full** adds read-only game memory access for live inventory and mastery information.

In Full mode, use **Data freshness → Refresh inventory** to see your holdings. For overlays, enable the relevant features in Settings. Use **Scan Screen** when you want to scan the current game screen.

For relic recommendations, use **Full** mode and enable **Relic Overlays**. Open the mission relic picker in Warframe. If the panel is missing, click **Scan Screen** and return to the picker with **Equip for Mission** visible. The **All** tab in Omnia fissures ranks up to four owned Lith, Meso, Neo or Axi relics by expected Platinum value at a refinement you own. Requiem relics are excluded.

On Windows, **Overlay** and **Full** access let Voidview listen for Warframe's real-time relic reward messages through DBWIN while the game is running. Voidview keeps reading `EE.log` in case a message is missed or another app already uses DBWIN. Check **Reader details → Log Monitor** on the Rewards page to see the current source status.

If rewards do not appear automatically, enable **Relic Overlays** in Settings. While the two, three or four reward cards are visible, click **Scan Screen** and return to Warframe before the vote ends. The manual scan reads the cards directly from the game window.

Open **Market → Buy** to search the public catalogue without signing in. Select an item to compare listings or open **Statistics** for prices and trade volume over 48 hours or 90 days. Copy a seller's whisper and paste it into Warframe chat to contact them. Link your account in **Market → My orders** to manage your own listings.

To sell, select the item and choose **Want to Sell**. Choose the rank or variant, enter your price and quantity, then select **Post order**. You can post in any access mode with Warframe closed. If Voidview has inventory data for that variant, it shows a stock estimate and labels saved counts. You decide the quantity.

In Full mode, once Voidview verifies your inventory, it records completed in-game sales, purchases and exchanges from the English EE.log while it runs, even with Data closed. Open **Data** to see locally observed balance and relic history or add trades manually. Market listings (including Sold) and whispers do not add trades. **Top market items** shows market-wide estimates from public closed orders over the last seven complete UTC days and only fetches updates when you request them. Gaps in account history reflect missing observations.

### Switch Warframe accounts

In **Full** mode, sign in to Warframe and open **Data**. After a successful inventory read, Voidview shows a local label such as **Account 1**. When you change accounts, wait for the new label before editing history. If the label does not change, use **Data freshness → Refresh inventory**. Events observed while Voidview cannot verify the account may be missing from history.

Each account has a separate local database for inventory, mastery, Rivens and history, with its own import backups. Preferences and public data such as prices and item catalogues are shared. Switching Warframe accounts leaves your warframe.market login unchanged. Orders go to the account signed in to warframe.market.

With Warframe closed, Full mode automatically opens the latest saved profile for read-only access. You can view its saved inventory, mastery, Rivens and history. You can also select another saved profile in **Data** or export its history. History from earlier versions appears under **Legacy data**. To move it, export JSON, sign in to the intended Warframe account, check the active label and follow the import steps below. Only import a file if its history belongs to that account.

Account numbers are local to your data folder. Voidview derives private folder names from the verified account ID and a random local key. For a full backup, close Voidview and keep the entire data folder together, including `account-seed-v1` and `accounts`. Keep that backup private. Without the matching key, Voidview cannot link existing folders to future logins.

To delete one profile, check its label in **Data**, choose **Clear profile** and confirm. This also removes that profile’s import backups. **Settings → Clear data** removes every profile, including legacy history, and resets your settings.

### Transfer history between computers

1. In Full mode, open **Data → Trade history** and choose **Export JSON** to save trades, relic openings and recorded balances. Partner names are hidden by default. If you choose **Show partners**, the button changes to **Export JSON + partners** and includes their names.
2. Save to a **new file** in a private local folder. Voidview leaves existing files untouched. Copy the JSON file to your other computer.
3. On the other computer, choose **Data → Trade history → Import history** and select that JSON file. Review the counts, then choose **Confirm merge** or **Cancel**. Voidview makes a local database backup before applying changes. Importing the same export again skips records already present.

On Linux, the file picker uses the desktop's XDG FileChooser portal, with Zenity as a fallback. If the dialog is unavailable, you can enter the file path directly.

On startup, Voidview checks Digital Extremes’ equipment and recipe data after six hours and relic data once it is more than 24 hours old. New Warframes, weapons and relics in supported categories can appear without an app update. To check after a game patch, use **Data freshness → Refresh item data**. The panel shows the source revision, and the last usable catalogue stays available offline. Relic chances and farming locations come from the [official drop tables](https://www.warframe.com/droptables).

<details>
<summary>Linux capture tips</summary>

KDE uses the Plasma ScreenCast portal and PipeWire. Niri 26.04 or later uses its GNOME ScreenCast portal backend. GNOME Wayland can scan an explicitly shared window. Sway 1.12 or later supports direct window capture, with fullscreen or borderless Warframe on one output.

On X11, Voidview detects the Warframe window automatically. Transparent overlays and **Scan Screen** require a compositing window manager. For Warframe running through Xwayland, launch with `VOIDVIEW_BACKEND=x11 voidview`.

</details>

## Disclaimer

Voidview is an unofficial fan-made tool. It is not affiliated with, endorsed by or sponsored by Digital Extremes or warframe.market. Warframe and related names are trademarks of Digital Extremes Ltd.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) for building, checks, the commit message convention and the release process. Report security issues privately as described in [SECURITY.md](SECURITY.md).

## License and attribution

Voidview is licensed under [GPL-3.0-only](LICENSE). See [NOTICE](NOTICE) for attribution and [THIRD_PARTY_NOTICES](THIRD_PARTY_NOTICES) for other sources. Voidview is unofficial and Warframe belongs to Digital Extremes.
