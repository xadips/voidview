//! Shared pieces of the per-crate mock Wayland compositors.

/// Implements `wayland_server::Dispatch` with an empty `request` handler.
///
/// The paths resolve in the calling crate, which must depend on `wayland-server`; the
/// interface and request types are the caller's own imports.
///
/// ```ignore
/// noop_dispatch!(Server {
///     WlCallback, (), wl_callback::Request;
///     WlOutput, usize, wl_output::Request;
/// });
/// ```
#[macro_export]
macro_rules! noop_dispatch {
    ($server:ty { $($interface:ty, $data:ty, $request:ty;)+ }) => {
        $(
            impl ::wayland_server::Dispatch<$interface, $data> for $server {
                fn request(
                    _: &mut Self,
                    _: &::wayland_server::Client,
                    _: &$interface,
                    _: $request,
                    _: &$data,
                    _: &::wayland_server::DisplayHandle,
                    _: &mut ::wayland_server::DataInit<'_, Self>,
                ) {
                }
            }
        )+
    };
}
