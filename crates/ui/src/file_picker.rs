//! Reusable native file and folder selection.

use slint::winit_030::WinitWindowAccessor;
use std::{
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
};

/// A request for one filesystem location.
#[derive(Clone, Debug)]
pub struct Request {
    kind: Kind,
    title: String,
    filename: Option<String>,
    directory: Option<PathBuf>,
    filters: Vec<(String, Vec<String>)>,
}

#[derive(Clone, Copy, Debug)]
enum Kind {
    Open,
    Save,
    Folder,
}

impl Request {
    fn new(kind: Kind, title: &str) -> Self {
        Self {
            kind,
            title: title.into(),
            filename: None,
            directory: None,
            filters: Vec::new(),
        }
    }
    pub fn open(title: &str) -> Self {
        Self::new(Kind::Open, title)
    }
    pub fn save(title: &str, filename: &str) -> Self {
        let mut request = Self::new(Kind::Save, title);
        request.filename = Some(filename.into());
        request
    }
    pub fn folder(title: &str) -> Self {
        Self::new(Kind::Folder, title)
    }
    pub fn filter(mut self, label: &str, extensions: &[&str]) -> Self {
        self.filters.push((
            label.into(),
            extensions.iter().map(|x| (*x).into()).collect(),
        ));
        self
    }
    pub fn directory(mut self, directory: &Path) -> Self {
        self.directory = Some(directory.to_owned());
        self
    }
}

pub type Selection = Result<Option<PathBuf>, String>;
pub type SelectionFuture<'a> = Pin<Box<dyn Future<Output = Selection> + 'a>>;

/// Implementations may be substituted by a test picker.
pub trait Picker {
    fn pick<'a>(&self, parent: &'a slint::Window, request: Request) -> SelectionFuture<'a>;
}

/// Native desktop picker.
pub struct NativePicker;

impl Picker for NativePicker {
    fn pick<'a>(&self, parent: &'a slint::Window, request: Request) -> SelectionFuture<'a> {
        if request.directory.as_deref().is_some_and(path_has_nul)
            || request.title.contains('\0')
            || request
                .filename
                .as_deref()
                .is_some_and(|s| s.contains('\0'))
            || request.filters.iter().any(|(label, exts)| {
                label.contains('\0') || exts.iter().any(|ext| ext.contains('\0'))
            })
        {
            return Box::pin(async {
                Err("The file picker request contains an invalid character.".into())
            });
        }
        Box::pin(async move {
            let window = parent
                .winit_window()
                .await
                .map_err(|_| "The native file picker is unavailable.".to_string())?;
            let mut dialog = rfd::AsyncFileDialog::new().set_title(&request.title);
            if let Some(path) = &request.directory {
                dialog = dialog.set_directory(path);
            }
            if let Some(name) = &request.filename {
                dialog = dialog.set_file_name(name);
            }
            for (label, extensions) in &request.filters {
                dialog = dialog.add_filter(label, extensions);
            }
            let dialog = dialog.set_parent(window.as_ref());
            let _window = window;
            let selected = match request.kind {
                Kind::Open => dialog.pick_file().await,
                Kind::Save => dialog.save_file().await,
                Kind::Folder => dialog.pick_folder().await,
            };
            // rfd reports both cancellation and backend failure as None.
            Ok(selected.map(|file| file.path().to_owned()))
        })
    }
}

fn path_has_nul(path: &Path) -> bool {
    path.as_os_str().as_encoded_bytes().contains(&0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    #[test]
    fn rejects_nul_in_native_path() {
        use std::os::unix::ffi::OsStrExt;
        assert!(path_has_nul(Path::new(std::ffi::OsStr::from_bytes(
            b"bad\0path"
        ))));
        assert!(!path_has_nul(Path::new("safe")));
    }

    #[test]
    fn headless_parent_returns_error_without_opening_dialog() {
        use slint::ComponentHandle;
        crate::test_support::set_headless_platform(false);
        let ui = crate::MainWindow::new().unwrap();
        let mut future = NativePicker.pick(ui.window(), Request::open("Open"));
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(matches!(
            future.as_mut().poll(&mut context),
            std::task::Poll::Ready(Err(_))
        ));
    }

    #[test]
    fn request_preserves_paths_and_filters() {
        let path = PathBuf::from("a directory");
        let request = Request::save("Export", "history.json")
            .filter("JSON", &["json"])
            .directory(&path);
        assert!(matches!(request.kind, Kind::Save));
        assert_eq!(request.directory, Some(path));
        assert_eq!(request.filters[0].1, ["json"]);
        assert_eq!(request.filename.as_deref(), Some("history.json"));
    }
}
