//! Background download of every catalogue thumbnail. The set comes from the public item
//! catalogue already cached on disk; the download itself is `thumbnails::Archive`, which
//! yields to visible requests and backs off when the server throttles.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use thumbnails::{ARTWORK_BASE_URL, Archive, ArchiveProgress, ArchiveStatus, Loader};
use warframe_acquisition::CatalogIndex;

/// Every artwork URL the Collection, Foundry, Relics and Market pages can show: classified
/// items and their components, recipe ingredients and relics. Unclassified catalogue entries
/// (skins, store items, enemies; about 10,000 more images) are never browsed and would take
/// most of the cache budget, so they stay on-demand. Sorted and deduplicated.
pub(crate) fn artwork_urls(index: &CatalogIndex) -> Vec<String> {
    let mut names: BTreeSet<&str> = BTreeSet::new();
    names.extend(
        index
            .classified_items()
            .filter_map(|(_, item)| item.image_name()),
    );
    names.extend(index.component_artwork_names());
    for recipe in index.recipes() {
        for component in &recipe.components {
            names.extend(
                component
                    .image_name
                    .as_deref()
                    .or_else(|| index.artwork_name(&component.path)),
            );
        }
    }
    for (_, tables) in index.relic_table_groups() {
        names.extend(
            tables
                .iter()
                .filter_map(|table| table.image_name.as_deref()),
        );
    }
    names
        .into_iter()
        .map(|name| format!("{ARTWORK_BASE_URL}{name}"))
        .collect()
}

#[derive(Default)]
enum Phase {
    #[default]
    Idle,
    /// Computing the set from the runtime's catalogue on a worker thread.
    Reading(Receiver<Vec<String>>),
    /// Set known; waiting for the shared loader.
    Ready(Vec<String>),
    Running(Archive),
}

#[derive(Default)]
pub(crate) struct CatalogueArt {
    /// The catalogue stamp the current phase was built from.
    stamp: Option<u64>,
    phase: Phase,
}

impl CatalogueArt {
    /// Advance one step on the UI thread. Returns true while another poll is needed.
    /// `stamp` identifies the loaded catalogue; a new one restarts the archive so added items
    /// are fetched. Without a loader (artwork disabled) nothing starts.
    pub(crate) fn tick(
        &mut self,
        loader: Option<&Loader>,
        stamp: Option<u64>,
        catalog: Option<&Arc<CatalogIndex>>,
    ) -> bool {
        let Some(catalog) = catalog else {
            return false;
        };
        if loader.is_none() {
            return false;
        }
        let stamp = stamp.unwrap_or(0);
        if self.stamp != Some(stamp) {
            self.stamp = Some(stamp);
            // Stop the old archive before computing the new set.
            self.phase = Phase::Idle;
            let catalog = Arc::clone(catalog);
            let (send, receive) = mpsc::sync_channel(1);
            if std::thread::Builder::new()
                .name("catalogue-art-set".into())
                .spawn(move || {
                    let _ = send.send(artwork_urls(&catalog));
                })
                .is_ok()
            {
                self.phase = Phase::Reading(receive);
            }
        }
        if let Phase::Reading(receiver) = &self.phase {
            match receiver.try_recv() {
                Ok(urls) => self.phase = Phase::Ready(urls),
                Err(TryRecvError::Empty) => return true,
                Err(TryRecvError::Disconnected) => self.phase = Phase::Idle,
            }
        }
        if let Phase::Ready(urls) = &mut self.phase
            && let Some(loader) = loader
        {
            let urls = std::mem::take(urls);
            self.phase = Phase::Running(Archive::start(loader, urls));
        }
        false
    }

    pub(crate) fn progress(&self) -> Option<ArchiveProgress> {
        match &self.phase {
            Phase::Running(archive) => Some(archive.progress()),
            _ => None,
        }
    }

    /// Diagnostics value. Never contains paths or personal data.
    pub(crate) fn summary(&self) -> String {
        match (&self.phase, self.progress()) {
            (_, Some(progress)) => summarize(&progress),
            (Phase::Reading(_) | Phase::Ready(_), _) => "preparing".into(),
            _ => "waiting for the item catalogue".into(),
        }
    }
}

fn grouped(value: usize) -> String {
    let digits = value.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

pub(crate) fn summarize(progress: &ArchiveProgress) -> String {
    let status = match progress.status {
        ArchiveStatus::Scanning => "checking the cache",
        ArchiveStatus::Downloading => "downloading",
        ArchiveStatus::Complete => "complete",
        ArchiveStatus::PausedForeground => "paused (loading visible art)",
        ArchiveStatus::PausedRateLimited => "paused (rate limited)",
        ArchiveStatus::PausedNetwork => "paused (network error)",
    };
    let mut text = format!(
        "{} / {}, {status}",
        grouped(progress.cached),
        grouped(progress.total)
    );
    if progress.unavailable > 0 {
        text.push_str(&format!(" · {} unavailable", grouped(progress.unavailable)));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_reports_counts_status_and_unavailable_images() {
        let mut progress = ArchiveProgress {
            total: 5020,
            cached: 3412,
            unavailable: 0,
            status: ArchiveStatus::PausedRateLimited,
        };
        assert_eq!(summarize(&progress), "3,412 / 5,020, paused (rate limited)");
        progress.status = ArchiveStatus::Complete;
        progress.unavailable = 3;
        progress.cached = 5017;
        assert_eq!(
            summarize(&progress),
            "5,017 / 5,020, complete · 3 unavailable"
        );
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(1000), "1,000");
        assert_eq!(grouped(1_234_567), "1,234,567");
    }

    #[test]
    fn artwork_set_covers_classified_items_and_relics_without_duplicates() {
        let json = br#"[
          {"uniqueName":"/Lotus/Frame/Ash","name":"Ash","type":"Warframe","category":"Warframes",
           "masterable":true,"imageName":"ash.png","components":[
             {"uniqueName":"/Lotus/Types/Recipes/AshBlueprint","name":"Blueprint","imageName":"ash.png"},
             {"uniqueName":"/Lotus/Types/Recipes/AshHelmetComponent","name":"Neuroptics","imageName":"neuro.png"}]},
          {"uniqueName":"/Lotus/Types/Game/Projections/T1VoidProjectionAxiA","name":"Axi A1 Intact",
           "type":"Relic","category":"Relics","imageName":"relic.png",
           "rewards":[{"item":{"name":"Ash Prime Blueprint","uniqueName":"/Lotus/Types/Recipes/AshPrimeBlueprint"},"chance":11}]},
          {"uniqueName":"/Lotus/Upgrades/Skins/Thing","name":"Thing","type":"Skin","category":"Skins","imageName":"skin.png"},
          {"uniqueName":"/Lotus/Frame/Bad","name":"Bad","type":"Warframe","category":"Warframes","masterable":true,"imageName":"../escape.png"}
        ]"#;
        let index = CatalogIndex::from_wfcd_json(json).unwrap();
        let urls = artwork_urls(&index);
        let wanted = |name: &str| urls.contains(&format!("{ARTWORK_BASE_URL}{name}"));
        assert!(wanted("ash.png") && wanted("relic.png"), "{urls:?}");
        assert!(!wanted("skin.png"), "unclassified entries stay on demand");
        assert!(urls.iter().all(|url| !url.contains("..")));
        let mut unique = urls.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique, urls, "sorted without duplicates");
    }

    #[test]
    fn nothing_starts_without_a_loader_or_catalogue() {
        let mut art = CatalogueArt::default();
        let catalog = Arc::new(CatalogIndex::default());
        assert!(!art.tick(None, Some(1), Some(&catalog)));
        assert!(!art.tick(None, Some(1), None));
        assert_eq!(art.summary(), "waiting for the item catalogue");
        assert!(art.progress().is_none());
    }
}
