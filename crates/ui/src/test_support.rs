//! Fixtures shared by the unit tests: the headless Slint platform and artwork-loader doubles.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use i_slint_backend_testing::{TestingBackend, TestingBackendOptions};

use crate::collection::{ArtLoader, ArtTicket};

/// Installs the software testing platform with mocked time.
pub(crate) fn set_headless_platform(threading: bool) {
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading,
        renderer_name: Some("software".into()),
    })))
    .unwrap();
}

/// A loaded thumbnail of the given size.
pub(crate) fn thumbnail(width: u32, height: u32, rgba: Vec<u8>) -> thumbnails::Outcome {
    Ok(Arc::new(thumbnails::Thumbnail {
        width,
        height,
        rgba,
    }))
}

/// A 1×1 thumbnail of one colour.
pub(crate) fn pixel(rgba: [u8; 4]) -> thumbnails::Outcome {
    thumbnail(1, 1, rgba.to_vec())
}

/// The colour of the 1×1 thumbnails the immediate loaders return.
pub(crate) const PIXEL: [u8; 4] = [12, 34, 56, 255];

/// A slot a test fills to finish a request; the ticket hands the outcome over once.
pub(crate) type Slot = Rc<RefCell<Option<thumbnails::Outcome>>>;

pub(crate) struct SlotTicket(pub(crate) Slot);

impl ArtTicket for SlotTicket {
    fn result(&self) -> Option<thumbnails::Outcome> {
        self.0.borrow_mut().take()
    }
}

/// A ticket that is already finished.
pub(crate) struct ReadyTicket(pub(crate) thumbnails::Outcome);

impl ArtTicket for ReadyTicket {
    fn result(&self) -> Option<thumbnails::Outcome> {
        Some(self.0.clone())
    }
}

/// Records each requested URL and resolves it at once to a [`PIXEL`] thumbnail.
pub(crate) struct ImmediateLoader(pub(crate) Rc<RefCell<Vec<String>>>);

impl ArtLoader for ImmediateLoader {
    fn request(&self, url: &str) -> Result<Box<dyn ArtTicket>, thumbnails::Error> {
        self.0.borrow_mut().push(url.to_owned());
        Ok(Box::new(ReadyTicket(pixel(PIXEL))))
    }
}
