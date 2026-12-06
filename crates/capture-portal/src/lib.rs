#![forbid(unsafe_code)]

#[cfg(target_os = "linux")]
mod buffer;
#[cfg(target_os = "linux")]
mod stream;

#[cfg(target_os = "linux")]
mod service;
#[cfg(target_os = "linux")]
pub use service::{Pixels, Service, Source};

#[cfg(all(test, target_os = "linux"))]
mod mock_tests;

#[cfg(all(test, target_os = "linux"))]
mod pipewire_tests;
