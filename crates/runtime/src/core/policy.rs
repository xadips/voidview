//! Applying and withdrawing [`AccessPolicy`] changes across core modules.

use crate::access::{self, AccessPolicy};
use crate::collection;
use crate::intent::{IntentError, Outcome};
use crate::kiosk_poller;
use crate::reward_session;
use crate::slices;

use super::{Core, Ctx};

impl Core {
    pub(super) fn apply_policy_change(&mut self, before: AccessPolicy) {
        let after = self.access.policy();
        if after != before {
            if before.acquire_inventory != after.acquire_inventory {
                self.trade_sales_seen.clear();
            }
            if self.profile_root.is_some() && before.acquire_inventory != after.acquire_inventory {
                self.profile_boundary(if after.acquire_inventory && self.health.game_running {
                    crate::data::ProfileMode::Verifying
                } else {
                    crate::data::ProfileMode::Waiting
                });
            }
            if before.acquire_inventory && !after.acquire_inventory && after.show_overlays {
                self.overlay_restart = self.overlay_ready || !self.overlay_pending.is_empty();
                self.reset_overlay();
            }
            if (before.acquire_inventory && !after.acquire_inventory)
                || (before.observe_process_presence && !after.observe_process_presence)
                || (before.capture_screen && !after.capture_screen)
                || (before.show_overlays && !after.show_overlays)
            {
                self.withdraw_policy();
            }
            if !self.access.transition_pending() && !self.access.suspended() {
                self.apply_policy();
            }
        }
    }

    fn withdraw_policy(&mut self) {
        let policy = self.access.policy();
        let backend = self.backends.inventory.clone();
        if !policy.show_overlays {
            self.overlay_restart = false;
            self.reset_overlay();
        }
        let mut ctx = ctx!(self);
        ctx.update_health(|health| {
            if !policy.observe_process_presence {
                health.game_running = false;
                health.game_presence_observed = false;
            }
            access::apply_policy_health(health, policy);
        });
        if !policy.acquire_inventory {
            crate::data::withdraw(&mut self.data, &mut ctx);
        }
        collection::on_policy(&mut self.collection, &backend, policy, &mut ctx);
        reward_session::on_policy(&mut self.reward_session, policy, &mut ctx);
        if !policy.capture_screen {
            kiosk_poller::prepare_retirement(&mut self.kiosk_poller, &mut ctx);
        }
        slices::on_policy(&mut self.cache, policy);
    }

    fn reset_overlay(&mut self) {
        self.overlay_generation = self.overlay_generation.wrapping_add(1);
        self.overlay_ready = false;
        for id in self.overlay_pending.drain(..) {
            self.outcomes
                .push((id, Outcome::Failed(IntentError::Cancelled)));
        }
    }

    pub(super) fn apply_policy(&mut self) {
        self.restore_latest_profile();
        let policy = self.access.policy();
        let backends = self.backends.clone();
        let mut ctx = ctx!(self);
        if policy.acquire_inventory && self.profile_root.is_none() {
            let _ =
                crate::data::refresh(&mut self.data, backends.inventory.clone(), None, &mut ctx);
        }
        access::on_policy(
            &mut self.access,
            &backends.monitor,
            &backends.access,
            &mut ctx,
        );
        collection::on_policy(&mut self.collection, &backends.inventory, policy, &mut ctx);
        if policy.acquire_inventory
            && backends.inventory.manages_profiles()
            && ctx.health.game_running
        {
            collection::on_inventory_synced(&mut self.collection, &backends.inventory, &mut ctx);
        }
        reward_session::on_policy(&mut self.reward_session, policy, &mut ctx);
        kiosk_poller::on_policy(&mut self.kiosk_poller, policy, &mut ctx);
        slices::on_policy(&mut self.cache, policy);
        if (self.overlay_auto || self.overlay_restart) && policy.show_overlays {
            self.overlay_restart = false;
            let _ = self.start_overlay(None, false);
        }
    }
}
