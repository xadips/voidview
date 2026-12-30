use super::*;

struct CancelAdapter<'a>(&'a CancelToken);

impl warframe_acquisition::InventoryCancellation for CancelAdapter<'_> {
    fn is_cancelled(&self) -> bool {
        self.0.is_cancelled()
    }
    fn cancelled(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
        Box::pin(self.0.cancelled())
    }
}

pub(super) struct BoxedTransport(
    pub(super) Box<dyn InventoryTransport + Send + Sync>,
    pub(super) CancelToken,
);

impl InventoryTransport for BoxedTransport {
    fn fetch(&self, authorization: &InventoryAuthorization) -> Result<Vec<u8>, AcquisitionError> {
        if self.1.is_cancelled() {
            return Err(AcquisitionError::InventoryRequestFailed);
        }
        self.0
            .fetch_cancellable(authorization, &CancelAdapter(&self.1))
    }
}

/// Stop a superseded scan between memory chunks. The caller maps cancellation to the runtime
/// cancellation result after acquisition returns, rather than exposing this temporary error.
pub(super) struct CancellableMemory<'a> {
    pub(super) game: &'a dyn GameAccess,
    pub(super) cancel: &'a CancelToken,
}

impl MemoryReader for CancellableMemory<'_> {
    fn readable_regions(
        &self,
        process: &warframe_acquisition::GameProcess,
    ) -> Result<Vec<warframe_acquisition::ReadableRegion>, AcquisitionError> {
        if self.cancel.is_cancelled() {
            return Err(AcquisitionError::ProcessExited { pid: process.pid() });
        }
        self.game.readable_regions(process)
    }

    fn read_at(
        &self,
        process: &warframe_acquisition::GameProcess,
        address: u64,
        buffer: &mut [u8],
    ) -> Result<usize, AcquisitionError> {
        if self.cancel.is_cancelled() {
            return Err(AcquisitionError::ProcessExited { pid: process.pid() });
        }
        self.game.read_at(process, address, buffer)
    }
}

pub(super) fn profile_lock<'a, T>(
    mutex: &'a Mutex<T>,
    cancel: &CancelToken,
) -> Result<std::sync::MutexGuard<'a, T>, BackendError> {
    loop {
        LiveInventory::check(cancel)?;
        match mutex.try_lock() {
            Ok(guard) => return Ok(guard),
            Err(std::sync::TryLockError::Poisoned(error)) => return Ok(error.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => {
                if !cancel.sleep(Duration::from_millis(25)) {
                    return Err(BackendError::Cancelled);
                }
            }
        }
    }
}
