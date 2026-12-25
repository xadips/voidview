//! Help texts. `check <name> --help` prints the live-check steps in full.

macro_rules! general_details {
    () => {
        "--offline reads caches only, without network or keyring access.\nExit codes: 0 ok, 1 failure, 2 usage.\nVOIDVIEW_HOME overrides the root for Voidview directories; otherwise XDG directories are used."
    };
}

pub const GENERAL_DETAILS: &str = if cfg!(debug_assertions) {
    concat!(
        general_details!(),
        "\nVOIDVIEW_PROC_ROOT overrides /proc for game lookup."
    )
} else {
    general_details!()
};

pub const OVERLAY: &str = "Show reward and kiosk overlays on Windows or Linux with Hyprland.";

pub const STATUS_DETAILS: &str = "Starts the runtime, waits for startup work to settle, and prints setup and health. Without --offline this can use the network.";
pub const WATCH_DETAILS: &str =
    "Starts the runtime and prints slice changes and intent outcomes as they arrive.";
pub const REFRESH_DETAILS: &str = "Inventory reads the running game in Full mode; item-data refreshes the catalogues and prices. Price requests are paced at three per second.";

pub const MODE: &str = "\
voidview-cli mode <companion|overlay|full>

Saves the access mode (setup.json) through the runtime and prints the result. Companion observes
nothing in the game; Overlay adds the log and the screen; Full adds memory (the inventory read).
Raising to Full runs the memory-access preflight and prints what it found, with the fix texts when
the kernel refused the open.
";

pub const FAKE: &str = "\
voidview-cli fake

Loads the deterministic fake session into the runtime (six entries, fake snapshot stamp, degraded
capture/catalogue/market rows) and prints a summary. In memory only: nothing is saved, so the real
saved collection is untouched. Allowed in every access mode: it reads nothing from the game, and its game monitor stays idle so a
running game cannot replace the fake rows.
";

pub const MERGE_HISTORY: &str = "\
voidview-cli merge-history --from <other.sqlite3> [--dry-run] [--database <path>]

Merges trade, relic and platinum/balance history from a Voidview database copied from another
PC (same account) into this profile. Events are deduplicated by their stable key and balance
samples by timestamp, with this profile's rows winning ties; inventories are not merged, so
each PC keeps its own latest scan. Close Voidview on both PCs first. A real merge writes a
timestamped backup of the target database beside it before changing anything; --dry-run only
prints the counts it would add.
";

pub const TIMERS: &str = "\
voidview-cli timers

Print the world timers from DE's public worldstate: open-world cycles, daily and weekly resets,
Sortie, Archon Hunt, Baro Ki'Teer, Nightwave and void fissures.
";

pub const MARKET: &str = "\
voidview-cli market <status|orders|sign-in <email>|sign-out>

  status          whether a token is held and where it is kept
  orders          read your orders from warframe.market and list them (no ids)
  sign-in <email> sign in; the password is read from stdin, with echo off at a terminal, never
                  from an argument
  sign-out        forget the token

Nothing here creates, edits or deletes an order; that is `check market-orders`.
";

pub const RIVENS: &str = "\
voidview-cli rivens

Full mode only (it reads the inventory from the running game, as `refresh inventory` does; set the
mode with `voidview-cli mode full`). Waits until the rivens slice holds the inventory and both data
sources have answered (DE's Public Export for base values and weapon names, the 44bananas sheet
for the verdict; fetched at runtime and cached for 7 days; --offline reads the caches only and
says so for a source it does not have), then prints:

  - the two data sources' status lines,
  - the counts: graded, revealed (challenge still running), veiled by class, unreadable by reason,
  - each graded riven: weapon, class, rank, rerolls, polarity, overall roll grade, the sheet's
    rating, and one line per stat with the value as the card shows it, its roll and grade, and
    whether the sheet wants it.

It prints weapon names on your own terminal and never a fingerprint, riven key or inventory id.
In any other mode it prints what to do and exits 1. --timeout SECS bounds the inventory read.
";

pub const CORPUS: &str = "\
voidview-cli corpus add <png> --kind <reward|kiosk> --theme TEXT [labels] [options]

Imports one own capture into the OCR corpus (crates/corpus), which needs captures of its own for
its gaps: HDR, the Legacy and Custom interfaces, native 1440p and 4K. The frame goes into the set `own-reward`
or `own-kiosk`; the crops are cut at the calibrated geometry; the plan `own-<kind>.json` records
the frame so `corpus-ingest` rebuilds the set byte for byte from the committed frame alone. Nothing
is written unless the whole set builds and validates. It never starts the runtime and never
touches your Voidview directories.

LABELS (read them off the screen; the labels are what the engines are scored against)
  reward  --card NAME            once per card, left to right (the count is the card count, 1 to 4)
                                 e.g. --card \"Braton Prime Blueprint\" --card \"2 X Forma Blueprint\"
  kiosk   --tile COL,ROW=NAME    a grid tile (columns 0 to 5 in Full, 0 to 10 in Legacy; rows 0 to 3),
                                 repeatable
          --basket NAME          a basket row, top to bottom, repeatable; a stack as printed:
                                 --basket \"3 X Kompressa Prime Barrel\"
          --scroll-dy PIXELS     the grid's scroll phase in this frame (default 0)

OPTIONS
  --theme TEXT     the colours seen (teal, amber, ...), not Warframe's own theme name; required
  --interface MODE the Options > Interface setting of the capture: full (default), legacy or
                   custom. Legacy kiosk frames are measured at 2560x1440 only; a custom kiosk
                   has no layout yet (rewards do)
  --scale PERCENT  the size slider, 50 to 99, with --interface custom only
  --hdr            the capture was made with HDR on
  --notes TEXT     anything the next reader should know
  --id ID          the frame id (letters, digits, - and _); default: the PNG's file name
  --corpus DIR     the corpus data directory (default crates/corpus/data in the current checkout;
                   required outside a checkout)
  --plans DIR      where the plan files live (default: plans/ beside the corpus directory)
  --no-blank       reward only: keep the whole frame (see below)
  --panels-only    kiosk only: paint everything outside the grid strip and the basket lanes black
  --dry-run        build and check everything in a scratch directory, print what would be
                   written, write nothing

PRIVACY
  Reward frames: everything outside the labelled title bands is painted black before the frame is
  committed (squad and player names appear elsewhere on the screen); the plan records the masks.
  --no-blank turns that off, for a frame known to hold nothing else.
  Kiosk frames are kept whole unless --panels-only paints out what the readers never look at (the
  header, balances, buttons), which also shrinks the committed frame. The kiosk shows no player
  names, but check the frame before you commit it; the command prints a reminder with its path.

Duplicate frame ids are refused. Commit the printed frame, manifest, crops and plan together.
";

#[cfg(feature = "live-checks")]
pub const INVENTORY_SYNC: &str = "\
voidview-cli check inventory-sync [--result PATH]

Reads and saves inventory from the running game in Full mode. Linux checks read-only
/proc/<pid>/mem access first. Windows opens the game's read-only handle during acquisition.

LIVE-CHECK STEPS
  1. Start Warframe and wait until you are logged in and in the Orbiter. On Linux, use Proton
     with the Steam Linux Runtime and leave kernel.yama.ptrace_scope at 1.
  2. Run these commands from a terminal on the host.
       cargo run --release -p cli -- mode full
       cargo run --release -p cli -- check inventory-sync
  3. Share the printed result file. From the repository root the default is
     target/live-checks/inventory-sync-<unix>.json. Elsewhere it is in the Voidview state
     directory's live-checks/. Use --result PATH to choose another location.

The report records the outcome, memory-access status, Linux ptrace_scope where available,
acquisition stages, row count, catalogue source and timings. It contains no item names, IDs,
account data or paths.
";

#[cfg(feature = "live-checks")]
pub const MARKET_SIGNIN: &str = "\
voidview-cli check market-signin [--result PATH]

Signs in to warframe.market, reads your orders and signs out. The list may be empty; no
orders are created, edited or deleted. The check uses an idle game monitor and does not need
Warframe or a particular desktop. Email and password are read hidden and never saved in the report.
If another account is linked, you must confirm replacing it; the check removes the linked token
when it signs out. A failed or timed-out sign-in or order read also attempts sign-out.

LIVE-CHECK STEPS
  1. Close Voidview and open a terminal on your desktop in the repository root.
  2. Run: cargo run --locked --release -p cli -- check market-signin
  3. Confirm the check, then enter your email and password at the hidden prompts. If the check is
     interrupted or sign-out is not confirmed, run the following and check its result:
     cargo run --locked --release -p cli -- market sign-out
  4. Share target/live-checks/market-signin-<unix>.json. Outside the repository root the default
     is the Voidview state directory's live-checks/; --result PATH chooses a different path.
The result contains fixed stage names, outcomes and timings, without account or order details.
";

#[cfg(feature = "live-checks")]
pub const MARKET_ORDERS: &str = "\
voidview-cli check market-orders [--item NAME] [--buy] [--result PATH]

Live check of order writes, against your real warframe.market account. It creates ONE sell
order for ONE copy of an item you hold, changes its price, and removes it. It asks for your
confirmation on this terminal before each of the three writes, and nothing is sent without a yes.

The test order is created hidden, so no other player can see it, at 99999 platinum, then edited to
99998 and removed: nobody can buy it even if it were visible. The item is the one you name with
--item (the exact name as it shows in the collection); without --item it is the held, listable
item with the lowest known price.

LIVE-CHECK STEPS
  1. Be signed in:    cargo run --release -p cli -- market sign-in <email>
     (the password is read from stdin, hidden)
  2. Have a saved inventory in Full mode (the market checks writes against what you hold):
       cargo run --release -p cli -- mode full
       cargo run --release -p cli -- check inventory-sync     (with Warframe running, once)
  3. Run:             cargo run --release -p cli -- check market-orders [--item \"Serration\"]
     Answer y three times: create, edit, remove. If an edit or remove fails, the check offers to
     remove the order again and says so loudly when one may be left on your account.
  4. Paste the printed result file into the next session. From the repository root the default is
     target/live-checks/market-orders-<unix>.json. Otherwise it is in the Voidview state directory's
     live-checks/. Use --result PATH to choose another location.

The result file holds ok or failed and the duration per step. It holds no order ids, item ids,
item names, prices of yours, tokens or emails.

BUY VARIANT: check market-orders --buy --item NAME
  Needs only a linked account (no Full mode, no saved inventory). It creates ONE hidden buy order
  for ONE copy of the item you name (any item warframe.market lists, exact name; ranked items at
  rank 0) at 1 platinum, then removes it. It asks before each of the two writes. The result file is
  target/live-checks/market-orders-buy-<unix>.json with the same fields as above.
";

#[cfg(feature = "live-checks")]
pub const RIVEN_COMPAT: &str = "\
voidview-cli check riven-compat [--result PATH]

Live check of riven grading: kitgun and zaw rivens name a chamber or a strike instead of a weapon,
and the grading only works when DE's export knows that part under the same path. This reads your
inventory (Full mode), grades every riven you own, and records, per riven class, how many resolve
to a weapon in the export. The weapon names and paths stay on this terminal's side of the check:
the result file holds counts only.

LIVE-CHECK STEPS
  1. Own at least one kitgun riven and one zaw riven (unveiled, with their stats rolled). A
     revealed one (challenge still running) has no weapon yet and is not counted.
  2. Start Warframe through Steam as usual and wait until you are in the Orbiter, logged in. Any
     desktop; the check reads the game's memory (read-only) and DE's and the sheet's public data.
  3. From a terminal on the host:
       cargo run --release -p cli -- mode full
       cargo run --release -p cli -- check riven-compat
  4. It prints the counts, one of three endings and the result path. From the repository root
     the default is target/live-checks/riven-compat-<unix>.json. Otherwise it is in the Voidview
     state directory's live-checks/. Use --result PATH to choose another location. Paste the
     printed file into the next session.

  ok            every kitgun and zaw riven resolves (at least one is owned)
  failed        a kitgun or zaw riven does not resolve, or the export or the inventory was missing
  inconclusive  no kitgun or zaw riven owned: nothing could be judged, so this is not a pass

The result holds the check name, the outcome with a fixed reason word, the time, the export and
sheet entry counts, and for every class the counts total, resolved, unresolved and unreadable
(unreadable rivens do not change the outcome). It holds no weapon names, paths, keys or
fingerprints.
";

#[cfg(all(test, feature = "live-checks"))]
mod tests {
    use crate::args::{Parsed, parse};

    fn text(path: &[&str]) -> String {
        let args = path.iter().copied().chain(["--help"]);
        match parse(args) {
            Ok(Parsed::Print(text)) => text,
            other => panic!("{path:?}: {other:?}"),
        }
    }

    #[test]
    fn every_topic_has_text_and_the_live_checks_list_their_steps() {
        for topic in [
            &[][..],
            &["status"][..],
            &["watch"][..],
            &["mode"][..],
            &["refresh"][..],
            &["fake"][..],
            &["timers"][..],
            &["market"][..],
            &["rivens"][..],
            &["corpus", "add"][..],
            &["check"][..],
            &["check", "inventory-sync"][..],
            &["check", "market-orders"][..],
            &["check", "market-signin"][..],
            &["check", "riven-compat"][..],
            &["check", "wayland"][..],
        ] {
            assert!(text(topic).lines().count() > 3, "{topic:?}");
        }
        for topic in [
            &["check", "inventory-sync"][..],
            &["check", "market-orders"][..],
            &["check", "market-signin"][..],
            &["check", "riven-compat"][..],
        ] {
            let help = text(topic);
            assert!(help.contains("LIVE-CHECK STEPS"), "{topic:?}");
            assert!(help.contains("target/live-checks/"), "{topic:?}");
        }
        let signin = text(&["check", "market-signin"][..]);
        assert!(signin.contains("interrupted or sign-out is not confirmed"));
        assert!(signin.contains("cargo run --locked --release -p cli -- market sign-out"));
    }

    #[test]
    fn the_corpus_help_names_every_option_and_the_privacy_rule() {
        let help = text(&["corpus", "add"][..]);
        for needle in [
            "--kind",
            "--card",
            "--tile",
            "--basket",
            "--theme",
            "--interface",
            "--scale",
            "--panels-only",
            "--hdr",
            "--notes",
            "--id",
            "--corpus",
            "--plans",
            "--no-blank",
            "--dry-run",
            "--scroll-dy",
            "own-reward",
            "own-kiosk",
            "outside the labelled title bands",
        ] {
            assert!(help.contains(needle), "the corpus help lacks {needle}");
        }
        assert!(text(&[][..]).contains("corpus"));
    }

    #[test]
    fn the_listings_and_topics_name_the_new_commands() {
        let general = text(&[][..]);
        assert!(general.contains("rivens"));
        for listing in [text(&["check"][..])] {
            for name in ["riven-compat", "wayland", "gamescope"] {
                assert!(listing.contains(name), "{listing}");
            }
        }
        let compat = text(&["check", "riven-compat"][..]);
        for needle in [
            "Full",
            "counts only",
            "inconclusive",
            "mode full",
            "--result",
        ] {
            assert!(compat.contains(needle), "{needle}");
        }
        let rivens = text(&["rivens"][..]);
        assert!(rivens.contains("Full mode only") && rivens.contains("never a fingerprint"));
        let wayland = text(&["check", "wayland"][..]);
        assert!(wayland.contains("voidview-cli check wayland"));
    }

    #[test]
    fn help_mentions_proc_root_only_in_debug_builds() {
        assert_eq!(
            text(&[][..]).contains("VOIDVIEW_PROC_ROOT"),
            cfg!(debug_assertions)
        );
    }

    #[test]
    fn help_never_suggests_root_or_a_wrapper() {
        for topic in [
            &[][..],
            &["check", "inventory-sync"][..],
            &["check", "market-orders"][..],
            &["check", "market-signin"][..],
            &["check", "riven-compat"][..],
            &["check", "wayland"][..],
        ] {
            let help = text(topic).to_lowercase();
            for banned in ["sudo", "setuid", "voidview-launch"] {
                assert!(!help.contains(banned), "{topic:?}: {banned}");
            }
        }
    }
}
