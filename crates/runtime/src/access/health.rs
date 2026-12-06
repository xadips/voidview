//! Policy health rows, memory-access preflight health and remediation texts.

use std::sync::Arc;

use warframe_acquisition::MemoryAccess;

use crate::core::Ctx;
use crate::model::{
    BackendHealth, HealthSlice, HealthState, MemoryFix, MemoryFixKind, MemoryFixOption,
};
use crate::worker::Capability;

use super::{AccessBackend, AccessPolicy, AccessState};

/// Marks the health rows of what `policy` prohibits as `Off`, and releases rows that were `Off`
/// and are allowed again.
pub(crate) fn apply_policy_health(health: &mut HealthSlice, policy: AccessPolicy) {
    fn row(row: &mut BackendHealth, allowed: bool) {
        match (allowed, row.state) {
            (false, state) if state != HealthState::Off => {
                *row = BackendHealth::new(HealthState::Off, "prohibited by the access mode");
            }
            (true, HealthState::Off) => *row = BackendHealth::default(),
            _ => {}
        }
    }
    row(&mut health.log_monitor, policy.allows(Capability::EeLog));
    let capture_allowed = policy.allows(Capability::Capture);
    row(&mut health.capture, capture_allowed);
    row(&mut health.rewards, capture_allowed);
    row(&mut health.kiosk, capture_allowed);
    let memory_allowed = policy.allows(Capability::ProcessMemory);
    row(&mut health.game_reader, memory_allowed);
    row(&mut health.memory_access, memory_allowed);
    if !memory_allowed {
        health.memory_fix = None;
    }
}

/// Writes the memory-access row for `access` while `policy` allows memory reads; leaves the
/// `Off` row [`apply_policy_health`] wrote otherwise.
pub(super) fn apply_memory_health(
    health: &mut HealthSlice,
    access: MemoryAccess,
    policy: AccessPolicy,
) {
    if !policy.allows(Capability::ProcessMemory) {
        return;
    }
    let (state, message) = match access {
        MemoryAccess::Unrestricted => {
            (HealthState::Ready, "Memory access is not restricted".into())
        }
        MemoryAccess::Pending { .. } => (
            HealthState::Idle,
            "Memory access is checked when Warframe runs".into(),
        ),
        MemoryAccess::Granted { scope } => (
            HealthState::Ready,
            format!("Warframe's memory can be opened{}", scope_suffix(scope)),
        ),
        MemoryAccess::Denied { scope } => (
            HealthState::Failed,
            format!(
                "The kernel refused access to Warframe's memory{}",
                scope_suffix(scope)
            ),
        ),
        MemoryAccess::Unknown { scope } => (
            HealthState::Degraded,
            format!("Memory access could not be checked{}", scope_suffix(scope)),
        ),
    };
    health.memory_access = BackendHealth::new(state, message);
    health.memory_fix = memory_fix(access);
}

fn scope_suffix(scope: Option<u8>) -> String {
    scope.map_or_else(String::new, |scope| {
        format!(" (kernel.yama.ptrace_scope={scope})")
    })
}

const FIX_TRADE_OFF: &str = "ptrace_scope=0 lets every program you run attach to and read every \
     other process you own, not only Warframe. Voidview stays read-only and never runs as root.";

const FIX_DROP_IN: &str =
    "echo 'kernel.yama.ptrace_scope = 0' | sudo tee /etc/sysctl.d/99-voidview-ptrace.conf";

/// The repairs for a refused open; `None` for every other state.
///
/// Steam's container is offered unless the scope is 3, which forbids attaching to anyone whatever
/// capabilities a process holds.
fn memory_fix(access: MemoryAccess) -> Option<MemoryFix> {
    let MemoryAccess::Denied { scope } = access else {
        return None;
    };
    let mut options = Vec::new();
    if scope != Some(3) {
        options.push(MemoryFixOption {
            kind: MemoryFixKind::LaunchThroughSteam,
            summary: "Launch Warframe through Steam. Steam's runtime container (Proton with the \
                      Steam Linux Runtime) allows the read without changing any system setting."
                .into(),
            commands: Vec::new(),
        });
    }
    options.push(MemoryFixOption {
        kind: MemoryFixKind::SysctlDropIn,
        summary: if scope == Some(3) {
            "Lower the setting permanently, then reboot: scope 3 cannot be changed while the \
             system is running. Remove any other setting of 3 as well."
        } else {
            "Lower the setting permanently, for a game that runs outside Steam's container."
        }
        .into(),
        commands: vec![FIX_DROP_IN.into(), "sudo sysctl --system".into()],
    });
    Some(MemoryFix {
        scope,
        options,
        trade_off: FIX_TRADE_OFF.into(),
    })
}

/// Called on the core thread whenever the live monitor reports the game process starting or
/// stopping, before the collection sees it.
///
/// A game that appears is the moment the preflight can open its memory, so it runs again. A game
/// that goes away leaves nothing to open: the state returns to pending, keeping the scope.
pub(crate) fn on_game_process(
    state: &mut AccessState,
    backend: &Arc<dyn AccessBackend>,
    running: bool,
    ctx: &mut Ctx<'_>,
) {
    let policy = ctx.policy();
    if !policy.allows(Capability::ProcessMemory) {
        return;
    }
    if running {
        state.memory = backend.memory_access();
    } else {
        state.memory = match state.memory {
            MemoryAccess::Unrestricted => MemoryAccess::Unrestricted,
            MemoryAccess::Pending { scope }
            | MemoryAccess::Granted { scope }
            | MemoryAccess::Denied { scope }
            | MemoryAccess::Unknown { scope } => MemoryAccess::Pending { scope },
        };
    }
    let memory = state.memory;
    ctx.update_health(|health| apply_memory_health(health, memory, policy));
}
