//! Runtime admission and account boundary handling.
use super::{Core, Ctx, Event};
use crate::{
    BackendError, Intent, IntentError, IntentId, Observation, Outcome, access, collection, market,
    selling,
};

impl Core {
    pub(super) fn profile_intent(&mut self, id: IntentId, intent: &Intent) -> bool {
        if let Intent::Data(crate::data::DataIntent::Scoped { generation, action }) = &intent
            && matches!(&**action, crate::data::DataIntent::ConfirmMarketProfile)
        {
            let mut status = crate::data::profile(&self.data).clone();
            let auth = self.market.confirmed_account_generation();
            let outcome = if *generation == status.generation
                && status.mode == crate::data::ProfileMode::Live
                && auth.is_some()
            {
                self.market_profile_auth = auth;
                status.market_confirmed = true;
                let mut ctx = ctx!(self);
                crate::data::set_profile(&mut self.data, status, &mut ctx);
                Outcome::Done
            } else {
                Outcome::Failed(IntentError::Denied(
                    "a verified profile and linked market account are required",
                ))
            };
            self.outcomes.push((id, outcome));
            return true;
        }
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
            self.market_profile_auth = None;
            self.profile_resume = None;
            let mut status = crate::data::profile(&self.data).clone();
            status.market_confirmed = false;
            let mut ctx = ctx!(self);
            crate::data::set_profile(&mut self.data, status, &mut ctx);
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
                Observation::InventoryVerificationRequired => self.profile_sync_boundary(),
                Observation::AccountLogin | Observation::GameProcess { running: true } => {
                    self.profile_boundary(crate::data::ProfileMode::Verifying)
                }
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
                    self.selling = selling::SellingState::default();
                    self.rivens.withdraw_profile();
                    if matches!(
                        status.mode,
                        crate::data::ProfileMode::Live | crate::data::ProfileMode::Saved
                    ) {
                        status.generation = status.generation.wrapping_add(1);
                        status.market_confirmed = false;
                        self.market_profile_auth = None;
                        self.invalidate_overlay_scans();
                    }
                }
                self.backends.inventory = backend.clone();
                status.mode = crate::data::ProfileMode::Live;
                status.id = Some(id);
                if let Some((previous, auth)) = self.profile_resume.take()
                    && previous == id
                    && auth.is_some()
                    && auth == self.market.confirmed_account_generation()
                {
                    self.market_profile_auth = auth;
                    status.market_confirmed = true;
                }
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
        if self.profile_root.is_some() && failed_profile_read {
            self.profile_resume = None;
            let mut status = crate::data::profile(&self.data).clone();
            status.mode = crate::data::ProfileMode::Waiting;
            status.id = None;
            status.market_confirmed = false;
            let mut ctx = ctx!(self);
            crate::data::set_profile(&mut self.data, status, &mut ctx);
        }
        if self.profile_root.is_some()
            && matches!(&*event, Event::Access(access::Event::MonitorExited { generation, .. }) if self.access.monitor_is_live(*generation))
        {
            self.profile_boundary(crate::data::ProfileMode::Waiting);
        }
        (had_live_profile, failed_profile_read)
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
            Event::ProfileOpened {
                generation,
                id,
                intent,
                result,
            } => {
                let status = crate::data::profile(&self.data).clone();
                let outcome = if generation != status.generation
                    || status.mode != crate::data::ProfileMode::Waiting
                    || !self.access.policy().acquire_inventory
                {
                    Outcome::Failed(IntentError::Cancelled)
                } else {
                    match *result {
                        Ok((binding, saved)) => {
                            self.collection.rebind(saved);
                            self.backends.inventory = binding.0.clone();
                            let mut status = status;
                            status.mode = crate::data::ProfileMode::Saved;
                            status.id = Some(id);
                            let mut ctx = ctx!(self);
                            crate::data::set_profile(&mut self.data, status, &mut ctx);
                            collection::on_profile(&mut self.collection, &binding.0, &mut ctx);
                            let _ = crate::data::refresh(&mut self.data, binding.0, None, &mut ctx);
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
