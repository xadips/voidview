//! Runtime admission and account boundary handling.
use super::{Core, Ctx, Event};
use crate::{
    BackendError, Intent, IntentError, IntentId, Observation, Outcome, access, collection, market,
    worker::Capability,
};

impl Core {
    /// Keep a display-only copy of the active inventory while verifying a refresh.
    pub(super) fn profile_refresh_boundary(&mut self) {
        let preview_profile = self.preview_profile.or(crate::data::profile(&self.data).id);
        let collection_preview = if self.collection.has_profile_preview()
            || (self.access.policy().acquire_inventory
                && matches!(
                    crate::data::profile(&self.data).mode,
                    crate::data::ProfileMode::Live | crate::data::ProfileMode::Saved
                )
                && crate::data::profile(&self.data).id.is_some())
        {
            self.collection.profile_preview()
        } else {
            None
        };
        let data_preview = collection_preview
            .as_ref()
            .map(|_| crate::data::refresh_preview(&self.data));
        let query = self.selling.query_for_refresh();
        self.profile_boundary(crate::data::ProfileMode::Verifying);
        if let (Some(preview), Some(data_preview)) = (collection_preview, data_preview) {
            self.preview_profile = preview_profile;
            self.selling.restore_refresh_query(query);
            self.collection.restore_profile_preview(preview);
            let mut ctx = ctx!(self);
            collection::publish_profile(&mut self.collection, &mut ctx);
            crate::data::restore_refresh_preview(&mut self.data, data_preview, &mut ctx);
        }
    }

    pub(super) fn restore_latest_profile(&mut self) {
        if self.profile_root.is_none()
            || !self.access.policy().acquire_inventory
            || self.health.game_running
            || !self.health.game_presence_observed
            || self.manual_profile_open
            || crate::data::profile(&self.data).mode != crate::data::ProfileMode::Waiting
        {
            return;
        }
        let generation = crate::data::profile(&self.data).generation;
        if self.auto_profile_requested == Some(generation) {
            return;
        }
        self.auto_profile_requested = Some(generation);
        if self.workers.has_retired(Capability::ProcessMemory) {
            self.pending_auto_profile = Some(generation);
            return;
        }
        self.launch_auto_profile(generation);
    }

    pub(super) fn launch_auto_profile(&mut self, generation: u64) {
        let Some(root) = self.profile_root.clone() else {
            return;
        };
        let mut ctx = ctx!(self);
        let _ = ctx.spawn(
            "profile-auto-open",
            Capability::ProcessMemory,
            None,
            Event::AutoProfileOpened {
                generation,
                result: Box::new(Err(BackendError::Refused(
                    "saved profile could not be opened",
                ))),
            },
            move |cancel| {
                let check = || {
                    if cancel.is_cancelled() {
                        Err(BackendError::Refused("saved profile cancelled"))
                    } else {
                        Ok(())
                    }
                };
                let result = check()
                    .and_then(|()| root.latest_saved_profile(cancel))
                    .and_then(|id| {
                        id.map(|id| {
                            check()?;
                            let binding = root.open_saved_profile(id)?;
                            check()?;
                            if binding.0.profile_id() != Some(id) {
                                return Err(BackendError::Refused("saved profile is unavailable"));
                            }
                            let saved = binding.0.load_saved()?;
                            check()?;
                            Ok((id, binding, saved))
                        })
                        .transpose()
                    });
                Event::AutoProfileOpened {
                    generation,
                    result: Box::new(result),
                }
            },
        );
    }

    pub(super) fn update_market_pair(&mut self) {
        let status = crate::data::profile(&self.data);
        let (account_generation, identity_revision) = self.market.identity_stamp();
        let stamp = (status.mode == crate::data::ProfileMode::Live
            && self.market.account_identity().is_some())
        .then_some((status.generation, account_generation, identity_revision));
        if stamp == self.market_pair_stamp {
            return;
        }
        let pair = stamp
            .and_then(|_| self.market.account_identity())
            .and_then(|identity| self.backends.inventory.market_pair_key(identity));
        if let (Some(previous), Some(next)) = (self.market_pair, pair)
            && previous != next
        {
            self.market.retire_profile_writes();
        }
        self.market_pair = pair;
        self.market_pair_stamp = stamp;
    }

    pub(super) fn profile_intent(&mut self, id: IntentId, intent: &Intent) -> bool {
        if matches!(
            &intent,
            Intent::Market(
                market::MarketIntent::SignIn { .. }
                    | market::MarketIntent::LinkToken { .. }
                    | market::MarketIntent::SignOut
            )
        ) && self.profile_root.is_some()
        {
            self.market.retire_profile_writes();
            if matches!(intent, Intent::Market(market::MarketIntent::SignOut)) {
                self.market_pair = None;
                self.market_pair_stamp = None;
            }
        }
        if let Intent::Data(crate::data::DataIntent::Scoped { generation, action }) = &intent
            && let crate::data::DataIntent::SelectProfile(profile_id) = &**action
        {
            let outcome = if *generation == crate::data::profile(&self.data).generation {
                self.select_saved_profile(*profile_id, id)
            } else {
                Outcome::Failed(IntentError::Cancelled)
            };
            self.outcomes.push((id, outcome));
            return true;
        }
        false
    }
    pub(super) fn profile_observation(&mut self, observation: &Observation) {
        if self.profile_root.is_some() && self.access.policy().acquire_inventory {
            match observation {
                Observation::InventoryVerificationRequired => self.profile_refresh_boundary(),
                Observation::AccountLogin | Observation::GameProcess { running: true } => {
                    self.profile_boundary(crate::data::ProfileMode::Verifying)
                }
                Observation::GameProcess { running: false }
                    if (!self.health.game_presence_observed
                        && crate::data::profile(&self.data).mode
                            != crate::data::ProfileMode::Live)
                        || (!self.health.game_running
                            && crate::data::profile(&self.data).mode
                                == crate::data::ProfileMode::Saved) => {}
                Observation::AccountLogout
                | Observation::GameProcess { running: false }
                | Observation::GameReplaced => {
                    self.profile_boundary(crate::data::ProfileMode::Waiting)
                }
                _ => {}
            }
        }
    }
    pub(super) fn prepare_profile_event(&mut self, event: &mut Event) -> (bool, bool) {
        let selling_query = (self.collection.has_profile_preview()
            && matches!(&*event, Event::Collection(collection::Event::InventoryRefreshed { generation, .. } | collection::Event::InventoryPanicked { generation, .. }) if self.collection.inventory_generation_is_current(*generation)))
            .then(|| self.selling.query_for_refresh());
        let preview_query = (self.collection.has_profile_preview()
            && matches!(&*event, Event::Collection(collection::Event::InventoryRefreshed { generation, result, .. })
                if self.collection.inventory_generation_is_current(*generation) && result.is_ok()))
            .then(|| self.collection.preview_query());
        if matches!(
            &*event,
            Event::Collection(collection::Event::InventoryRefreshed { generation, .. }
                | collection::Event::InventoryPanicked { generation, .. })
                if self.collection.inventory_generation_is_current(*generation)
        ) && self.collection.has_profile_preview()
        {
            self.collection.rebind(collection::InventoryRead::default());
            let mut ctx = ctx!(self);
            crate::data::clear_refresh_preview(&mut self.data, &mut ctx);
        }
        if self.profile_root.is_some()
            && let Event::Collection(collection::Event::InventoryRefreshed {
                generation,
                result,
                ..
            }) = event
            && self.collection.inventory_generation_is_current(*generation)
            && let Ok(read) = result.as_mut()
        {
            let valid = read
                .profile
                .as_ref()
                .and_then(|binding| binding.0.profile_id().map(|id| (id, binding.0.clone())))
                .filter(|(id, _)| *id != 0);
            if let Some((id, backend)) = valid {
                let mut status = crate::data::profile(&self.data).clone();
                let same_live =
                    status.mode == crate::data::ProfileMode::Live && status.id == Some(id);
                if !same_live {
                    self.market.retire_profile_writes();
                    self.collection.rebind(collection::InventoryRead::default());
                    self.selling = self.selling.retain_public();
                    self.rivens.withdraw_profile();
                    if matches!(
                        status.mode,
                        crate::data::ProfileMode::Live | crate::data::ProfileMode::Saved
                    ) {
                        status.generation = status.generation.wrapping_add(1);
                        self.invalidate_overlay_scans();
                    }
                }
                self.backends.inventory = backend.clone();
                status.mode = crate::data::ProfileMode::Live;
                status.id = Some(id);
                let mut ctx = ctx!(self);
                if !same_live {
                    collection::on_profile(&mut self.collection, &backend, &mut ctx);
                    crate::data::withdraw(&mut self.data, &mut ctx);
                    crate::data::set_profile(&mut self.data, status, &mut ctx);
                    let _ = crate::data::refresh(&mut self.data, backend, None, &mut ctx);
                    self.refresh_profiles();
                }
            } else {
                **result = Err(BackendError::Refused(
                    "inventory account could not be verified",
                ));
            }
        }
        let had_live_profile =
            crate::data::profile(&self.data).mode == crate::data::ProfileMode::Live;
        let failed_profile_read = match &*event {
            Event::Collection(collection::Event::InventoryRefreshed {
                generation, result, ..
            }) => self.collection.inventory_generation_is_current(*generation) && result.is_err(),
            Event::Collection(collection::Event::InventoryPanicked { generation, .. }) => {
                self.collection.inventory_generation_is_current(*generation)
            }
            _ => false,
        };
        if self.profile_root.is_some()
            && failed_profile_read
            && !(crate::data::profile(&self.data).mode == crate::data::ProfileMode::Saved
                && !self.health.game_running)
        {
            let mut status = crate::data::profile(&self.data).clone();
            status.mode = crate::data::ProfileMode::Waiting;
            status.id = None;
            let mut ctx = ctx!(self);
            crate::data::set_profile(&mut self.data, status, &mut ctx);
        }
        if self.profile_root.is_some()
            && matches!(&*event, Event::Access(access::Event::MonitorExited { generation, .. }) if self.access.monitor_is_live(*generation))
        {
            self.profile_boundary(crate::data::ProfileMode::Waiting);
        }
        if let Some(query) = selling_query {
            self.selling.restore_refresh_query(query);
            self.preview_profile = None;
        }
        if !failed_profile_read && let Some(query) = preview_query {
            self.collection.restore_query_on_read(query);
        }
        (had_live_profile, failed_profile_read)
    }
    fn activate_saved_profile(
        &mut self,
        id: u32,
        binding: collection::ProfileBinding,
        saved: collection::InventoryRead,
    ) {
        self.collection.rebind(saved);
        self.backends.inventory = binding.0.clone();
        let mut status = crate::data::profile(&self.data).clone();
        status.mode = crate::data::ProfileMode::Saved;
        status.id = Some(id);
        let mut ctx = ctx!(self);
        crate::data::set_profile(&mut self.data, status, &mut ctx);
        collection::on_profile(&mut self.collection, &binding.0, &mut ctx);
        let _ = crate::data::refresh(&mut self.data, binding.0, None, &mut ctx);
    }

    pub(super) fn handle_profile_result(&mut self, event: Event) -> Option<Event> {
        match event {
            Event::ProfileList {
                generation,
                sequence,
                result,
            } => {
                let mut status = crate::data::profile(&self.data).clone();
                if generation == status.generation
                    && sequence == self.profile_list_sequence
                    && self.access.policy().acquire_inventory
                {
                    let mut ctx = ctx!(self);
                    match result {
                        Ok(ids) => {
                            status.available = ids;
                            crate::data::set_profile(&mut self.data, status, &mut ctx);
                        }
                        Err(_) => crate::data::profile_error(
                            &mut self.data,
                            "Saved profiles could not be listed.",
                            &mut ctx,
                        ),
                    }
                }
                None
            }
            Event::AutoProfileOpened { generation, result } => {
                let status = crate::data::profile(&self.data).clone();
                if generation == status.generation
                    && status.mode == crate::data::ProfileMode::Waiting
                    && self.access.policy().acquire_inventory
                    && !self.health.game_running
                    && self.health.game_presence_observed
                {
                    match *result {
                        Ok(Some((id, binding, saved))) => {
                            self.activate_saved_profile(id, binding, saved);
                        }
                        Ok(None) => {}
                        Err(_) => {
                            let mut ctx = ctx!(self);
                            crate::data::profile_error(
                                &mut self.data,
                                "Saved profile could not be opened.",
                                &mut ctx,
                            );
                        }
                    }
                }
                None
            }
            Event::ProfileOpened {
                generation,
                id,
                intent,
                result,
            } => {
                self.manual_profile_open = false;
                let status = crate::data::profile(&self.data).clone();
                let outcome = if generation != status.generation
                    || status.mode != crate::data::ProfileMode::Waiting
                    || !self.access.policy().acquire_inventory
                {
                    Outcome::Failed(IntentError::Cancelled)
                } else {
                    match *result {
                        Ok((binding, saved)) => {
                            self.activate_saved_profile(id, binding, saved);
                            Outcome::Done
                        }
                        Err(error) => {
                            let mut ctx = ctx!(self);
                            crate::data::profile_error(
                                &mut self.data,
                                "Saved profile could not be opened.",
                                &mut ctx,
                            );
                            Outcome::Failed(error.into())
                        }
                    }
                };
                self.outcomes.push((intent, outcome));
                None
            }
            event => Some(event),
        }
    }
}
