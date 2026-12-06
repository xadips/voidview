use warframe_acquisition::{MemoryAccess, parse_ptrace_scope};

#[test]
fn parses_the_kernel_file_format() {
    assert_eq!(parse_ptrace_scope("0\n"), Some(0));
    assert_eq!(parse_ptrace_scope("1"), Some(1));
    assert_eq!(parse_ptrace_scope(" 3 \n"), Some(3));
    assert_eq!(parse_ptrace_scope(""), None);
    assert_eq!(parse_ptrace_scope("-1\n"), None);
    assert_eq!(parse_ptrace_scope("one"), None);
    assert_eq!(parse_ptrace_scope("1 2"), None);
    assert_eq!(parse_ptrace_scope("999"), None);
}

#[test]
fn only_granted_and_unrestricted_are_permitted() {
    assert!(MemoryAccess::Unrestricted.is_permitted());
    assert!(MemoryAccess::Granted { scope: Some(1) }.is_permitted());
    assert!(MemoryAccess::Granted { scope: None }.is_permitted());
    assert!(!MemoryAccess::Pending { scope: Some(1) }.is_permitted());
    assert!(!MemoryAccess::Denied { scope: Some(1) }.is_permitted());
    assert!(!MemoryAccess::Denied { scope: None }.is_permitted());
    assert!(!MemoryAccess::Unknown { scope: Some(2) }.is_permitted());
}

#[cfg(target_os = "linux")]
mod procfs {
    use std::{fs, os::unix::fs::PermissionsExt, path::Path};

    use warframe_acquisition::memory_access_preflight;

    use super::*;

    fn write_file(root: &Path, relative: &str, contents: &str) {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn scope(root: &Path, contents: &str) {
        write_file(root, "sys/kernel/yama/ptrace_scope", contents);
    }

    /// A game process as discovery wants it: `comm`, `stat`, `maps`, and a `mem` file.
    fn game(root: &Path, pid: u32) {
        write_file(root, &format!("{pid}/comm"), "Warframe.x64.exe\n");
        let mut fields = vec!["0".to_owned(); 18];
        fields.push("777".to_owned());
        write_file(
            root,
            &format!("{pid}/stat"),
            &format!("{pid} (Warframe.x64.exe) S {}\n", fields.join(" ")),
        );
        write_file(
            root,
            &format!("{pid}/maps"),
            "140000000-140001000 r--p 00000000 08:01 1 /games/Warframe/Warframe.x64.exe\n",
        );
        write_file(root, &format!("{pid}/mem"), "memory");
    }

    fn set_mode(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    /// Whether a mode-000 file still opens (running as root): then refusals cannot be staged.
    fn refusals_cannot_be_staged(root: &Path) -> bool {
        let probe = root.join("probe");
        fs::write(&probe, "x").unwrap();
        set_mode(&probe, 0);
        fs::File::open(&probe).is_ok()
    }

    #[test]
    fn no_game_process_is_pending_with_the_scope() {
        let root = tempfile::tempdir().unwrap();
        scope(root.path(), "1\n");
        write_file(root.path(), "42/comm", "bash\n");

        assert_eq!(
            memory_access_preflight(root.path()),
            MemoryAccess::Pending { scope: Some(1) }
        );
    }

    #[test]
    fn a_missing_or_garbled_scope_is_none_and_never_decides() {
        for contents in [None, Some("garbage")] {
            let root = tempfile::tempdir().unwrap();
            if let Some(contents) = contents {
                scope(root.path(), contents);
            }
            assert_eq!(
                memory_access_preflight(root.path()),
                MemoryAccess::Pending { scope: None }
            );
            game(root.path(), 900);
            assert_eq!(
                memory_access_preflight(root.path()),
                MemoryAccess::Granted { scope: None }
            );
        }
    }

    #[test]
    fn an_openable_mem_is_granted_whatever_the_scope() {
        for text in ["0\n", "1\n", "2\n", "3\n"] {
            let root = tempfile::tempdir().unwrap();
            scope(root.path(), text);
            game(root.path(), 900);

            assert_eq!(
                memory_access_preflight(root.path()),
                MemoryAccess::Granted {
                    scope: parse_ptrace_scope(text)
                },
                "{text:?}"
            );
        }
    }

    #[test]
    fn a_refused_mem_open_is_denied() {
        let root = tempfile::tempdir().unwrap();
        if refusals_cannot_be_staged(root.path()) {
            return;
        }
        scope(root.path(), "1\n");
        game(root.path(), 900);
        set_mode(&root.path().join("900/mem"), 0);

        assert_eq!(
            memory_access_preflight(root.path()),
            MemoryAccess::Denied { scope: Some(1) }
        );
    }

    #[test]
    fn a_refused_maps_read_in_discovery_is_denied() {
        let root = tempfile::tempdir().unwrap();
        if refusals_cannot_be_staged(root.path()) {
            return;
        }
        scope(root.path(), "1\n");
        game(root.path(), 900);
        set_mode(&root.path().join("900/maps"), 0);

        assert_eq!(
            memory_access_preflight(root.path()),
            MemoryAccess::Denied { scope: Some(1) }
        );
    }

    #[test]
    fn a_mem_that_cannot_be_opened_for_another_reason_is_unknown() {
        let root = tempfile::tempdir().unwrap();
        scope(root.path(), "1\n");
        game(root.path(), 900);
        // A symlink to itself: the open fails with ELOOP, neither a refusal nor a missing file.
        let mem = root.path().join("900/mem");
        fs::remove_file(&mem).unwrap();
        std::os::unix::fs::symlink("mem", &mem).unwrap();

        assert_eq!(
            memory_access_preflight(root.path()),
            MemoryAccess::Unknown { scope: Some(1) }
        );
    }

    #[test]
    fn a_mem_symlink_to_another_file_is_not_granted() {
        let root = tempfile::tempdir().unwrap();
        scope(root.path(), "1\n");
        game(root.path(), 900);
        write_file(root.path(), "decoy", "decoy");
        let mem = root.path().join("900/mem");
        fs::remove_file(&mem).unwrap();
        std::os::unix::fs::symlink(root.path().join("decoy"), &mem).unwrap();

        let access = memory_access_preflight(root.path());
        assert!(
            !matches!(access, MemoryAccess::Granted { .. }),
            "{access:?}"
        );
        assert_eq!(access, MemoryAccess::Unknown { scope: Some(1) });
    }

    #[test]
    fn an_unreadable_root_is_unknown() {
        let root = tempfile::tempdir().unwrap();

        assert_eq!(
            memory_access_preflight(&root.path().join("absent")),
            MemoryAccess::Unknown { scope: None }
        );
    }

    #[test]
    fn the_preflight_ranks_games_like_inventory_reads() {
        // The Wine-named process ranks below the full-named one; only the better one is opened.
        let root = tempfile::tempdir().unwrap();
        if refusals_cannot_be_staged(root.path()) {
            return;
        }
        scope(root.path(), "1\n");
        game(root.path(), 100);
        set_mode(&root.path().join("100/mem"), 0);
        game(root.path(), 200);
        write_file(root.path(), "200/comm", "Warframe.x64.ex\n");

        assert_eq!(
            memory_access_preflight(root.path()),
            MemoryAccess::Denied { scope: Some(1) }
        );
    }
}
