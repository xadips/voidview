//! Renderer selection and software fallback. Slint's winit platform can be set only once, so
//! pre-platform GPU failures fall back in-process; later failures restart with the software renderer.

use std::fmt;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Renderer {
    FemtovgWgpu,
    Software,
}

impl Renderer {
    pub const ALL: [Self; 2] = [Self::FemtovgWgpu, Self::Software];

    pub fn cli_name(self) -> &'static str {
        match self {
            Self::FemtovgWgpu => "femtovg-wgpu",
            Self::Software => "software",
        }
    }

    pub fn slint_name(self) -> &'static str {
        self.cli_name()
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::FemtovgWgpu => "FemtoVG on wgpu",
            Self::Software => "Slint software renderer",
        }
    }

    pub fn from_cli(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.cli_name() == name)
    }
}

impl fmt::Display for Renderer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.cli_name())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Selection {
    pub requested: Option<Renderer>,
    pub selected: Renderer,
    pub fallback: Option<String>,
}

impl Selection {
    /// Whether a failure after selection may be retried with the software renderer.
    pub fn may_fall_back_later(&self) -> bool {
        self.selected == Renderer::FemtovgWgpu && self.requested != Some(Renderer::FemtovgWgpu)
    }
}

/// Uses the requested renderer alone, or tries wgpu then software by default.
pub fn attempts(requested: Option<Renderer>) -> Vec<Renderer> {
    match requested {
        Some(renderer) => vec![renderer],
        None => vec![Renderer::FemtovgWgpu, Renderer::Software],
    }
}

/// Tries each attempt with `apply` until one succeeds. `apply` must not have side effects when
/// it fails (Slint's `select` returns before setting the platform when wgpu has no adapter).
pub fn select_with(
    requested: Option<Renderer>,
    mut apply: impl FnMut(Renderer) -> Result<(), String>,
) -> Result<Selection, String> {
    let mut failures = Vec::new();
    for renderer in attempts(requested) {
        match apply(renderer) {
            Ok(()) => {
                return Ok(Selection {
                    requested,
                    selected: renderer,
                    fallback: (!failures.is_empty()).then(|| failures.join("; ")),
                });
            }
            Err(error) => failures.push(format!("{renderer}: {error}")),
        }
    }
    Err(failures.join("; "))
}

fn apply_to_slint(renderer: Renderer) -> Result<(), String> {
    let selector = slint::BackendSelector::new()
        .backend_name("winit".into())
        .with_winit_custom_application_handler(crate::wheel::WheelInput::default())
        .renderer_name(renderer.slint_name().into());
    let selector = match renderer {
        // Fails fast, before the platform is set, when no GPU-backed adapter exists.
        Renderer::FemtovgWgpu => {
            selector.require_wgpu_30(slint::wgpu_30::WGPUConfiguration::default())
        }
        Renderer::Software => selector,
    };
    selector
        .select()
        .map_err(|error| describe_select_error(&error.to_string()))
}

/// winit creates its event loop once per process, even when the attempt then fails, so a second
/// `select` after a failure inside winit reports this instead of anything useful.
const EVENT_LOOP_ONCE: &str = "EventLoop can't be recreated";

fn describe_select_error(error: &str) -> String {
    if error.contains(EVENT_LOOP_ONCE) {
        "not retried: the first attempt had already created winit's event loop".into()
    } else {
        error.into()
    }
}

pub fn select(requested: Option<Renderer>) -> Result<Selection, String> {
    select_with(requested, apply_to_slint)
}

/// The arguments for a restart with the software renderer: the originals without any
/// `--renderer`, then the internal software retry flag.
pub fn reexec_arguments(original: &[std::ffi::OsString]) -> Vec<std::ffi::OsString> {
    let mut arguments = Vec::new();
    let mut iter = original.iter();
    while let Some(argument) = iter.next() {
        if argument == "--renderer" {
            iter.next();
        } else if argument
            .to_str()
            .is_some_and(|arg| arg.starts_with("--renderer="))
        {
            continue;
        } else if argument == "--" {
            arguments.push("--software-retry".into());
            arguments.push(argument.clone());
            arguments.extend(iter.cloned());
            return arguments;
        } else {
            arguments.push(argument.clone());
        }
    }
    arguments.push("--software-retry".into());
    arguments
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn strings(values: &[&str]) -> Vec<std::ffi::OsString> {
        values.iter().map(std::ffi::OsString::from).collect()
    }

    #[test]
    fn names_round_trip() {
        for renderer in Renderer::ALL {
            assert_eq!(Renderer::from_cli(renderer.cli_name()), Some(renderer));
        }
        assert_eq!(Renderer::from_cli("skia"), None);
        assert_eq!(Renderer::from_cli("femtovg"), None);
    }

    #[test]
    fn automatic_choice_tries_wgpu_first_then_software() {
        let tried = RefCell::new(Vec::new());
        let selection = select_with(None, |renderer| {
            tried.borrow_mut().push(renderer);
            Ok(())
        })
        .unwrap();
        assert_eq!(*tried.borrow(), [Renderer::FemtovgWgpu]);
        assert_eq!(selection.selected, Renderer::FemtovgWgpu);
        assert_eq!(selection.fallback, None);
        assert!(selection.may_fall_back_later());
    }

    #[test]
    fn software_is_used_when_wgpu_cannot_start() {
        let selection = select_with(None, |renderer| match renderer {
            Renderer::FemtovgWgpu => Err("no GPU-backed adapter".into()),
            Renderer::Software => Ok(()),
        })
        .unwrap();
        assert_eq!(selection.selected, Renderer::Software);
        assert_eq!(
            selection.fallback.as_deref(),
            Some("femtovg-wgpu: no GPU-backed adapter")
        );
        assert!(!selection.may_fall_back_later());
    }

    #[test]
    fn an_explicit_choice_is_the_only_attempt() {
        let tried = RefCell::new(Vec::new());
        let result = select_with(Some(Renderer::FemtovgWgpu), |renderer| {
            tried.borrow_mut().push(renderer);
            Err("no adapter".into())
        });
        assert_eq!(*tried.borrow(), [Renderer::FemtovgWgpu]);
        assert_eq!(result, Err("femtovg-wgpu: no adapter".to_owned()));

        let selection = select_with(Some(Renderer::Software), |_| Ok(())).unwrap();
        assert_eq!(selection.selected, Renderer::Software);
        assert_eq!(selection.requested, Some(Renderer::Software));
        // A strict wgpu choice never falls back later either.
        let strict = Selection {
            requested: Some(Renderer::FemtovgWgpu),
            selected: Renderer::FemtovgWgpu,
            fallback: None,
        };
        assert!(!strict.may_fall_back_later());
    }

    #[test]
    fn every_failure_is_reported_when_nothing_starts() {
        let result = select_with(None, |renderer| Err(format!("{renderer} broke")));
        assert_eq!(
            result,
            Err("femtovg-wgpu: femtovg-wgpu broke; software: software broke".to_owned())
        );
    }

    #[test]
    fn a_second_attempt_after_winit_started_is_not_blamed_on_the_renderer() {
        assert_eq!(
            describe_select_error(
                "Error initializing winit event loop: EventLoop can't be recreated"
            ),
            "not retried: the first attempt had already created winit's event loop"
        );
        assert_eq!(describe_select_error("no adapter"), "no adapter");
    }

    #[test]
    fn the_restart_replaces_any_renderer_argument() {
        assert_eq!(
            reexec_arguments(&strings(&[
                "--fake",
                "--renderer",
                "femtovg-wgpu",
                "--page",
                "setup"
            ])),
            strings(&["--fake", "--page", "setup", "--software-retry"])
        );
        assert_eq!(
            reexec_arguments(&strings(&[
                "--renderer=femtovg-wgpu",
                "--live-check",
                "shell"
            ])),
            strings(&["--live-check", "shell", "--software-retry"])
        );
        assert_eq!(reexec_arguments(&[]), strings(&["--software-retry"]));
        assert_eq!(
            reexec_arguments(&strings(&["--", "--renderer", "file"])),
            strings(&["--software-retry", "--", "--renderer", "file"])
        );
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            let path = std::ffi::OsString::from_vec(vec![0xff]);
            assert_eq!(reexec_arguments(std::slice::from_ref(&path))[0], path);
        }
    }
}
