use super::*;
use crate::renderer::Renderer;

fn report() -> RendererReport {
    RendererReport::new(
        &Selection {
            requested: None,
            selected: Renderer::Software,
            fallback: Some("femtovg-wgpu: no adapter".into()),
        },
        NotifierState::Unsupported,
        None,
    )
}

#[test]
fn desktop_token_sanitising() {
    assert_eq!(sanitize_token("Hyprland").as_deref(), Some("Hyprland"));
    assert_eq!(sanitize_token("/home/x"), None);
    assert_eq!(sanitize_token(""), None);
    assert_eq!(sanitize_token(&"a".repeat(33)), None);
}

#[test]
fn collection_progress_result_discards_notes() {
    let mut recorder = Recorder::for_kind(CheckKind::CollectionProgress);
    recorder.set_status(0, CheckStatus::Pass);
    recorder.set_notes(0, "personal fixture text");
    let result = recorder.finish(UNIX_EPOCH, true, report(), DisplayInfo::default());
    assert_eq!(result.check, "collection-progress");
    assert_eq!(result.checklist[0].status, CheckStatus::Pass);
    assert!(result.checklist.iter().all(|entry| entry.notes.is_empty()));
}

#[test]
fn account_profiles_result_discards_notes() {
    let mut recorder = Recorder::for_kind(CheckKind::AccountProfiles);
    recorder.set_notes(0, "private fixture");
    let result = recorder.finish(UNIX_EPOCH, false, report(), DisplayInfo::default());
    assert!(result.checklist.iter().all(|entry| entry.notes.is_empty()));
    assert!(
        !serde_json::to_string(&result)
            .unwrap()
            .contains("private fixture")
    );
}

#[test]
fn result_file_has_answers_and_no_personal_data() {
    let mut recorder = Recorder::new();
    recorder.set_status(0, CheckStatus::Pass);
    recorder.set_status(2, CheckStatus::Fail);
    recorder.set_notes(2, "title bar smeared");
    recorder.set_status(99, CheckStatus::Pass);
    recorder.note_scale(1.6);
    recorder.toggles = 3;
    let result = recorder.finish(
        UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000),
        true,
        report(),
        DisplayInfo {
            scale_factor: Some(1.6),
            scale_factors_seen: vec![],
            physical_size: Some([1600, 900]),
        },
    );
    assert_eq!(
        write_result(Path::new("/"), &result).unwrap_err().kind(),
        std::io::ErrorKind::InvalidInput
    );
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("out").join("shell.json");
    write_result(&path, &result).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(json["check"], "shell");
    assert_eq!(json["schema"], 2);
    assert_eq!(json["finished_utc"], "2023-11-14T22:13:20Z");
    assert_eq!(json["slint_version"], "1.19.0");
    assert_eq!(json["fake_session"], true);
    assert_eq!(json["renderer"]["selected"], "software");
    assert_eq!(json["renderer"]["fallback"], "femtovg-wgpu: no adapter");
    assert_eq!(json["renderer"]["rendering_notifier"], "unsupported");
    assert!((json["display"]["scale_factors_seen"][0].as_f64().unwrap() - 1.6).abs() < 1e-6);
    assert_eq!(json["display"]["physical_size"][1], 900);
    assert_eq!(json["reflow_toggles"], 3);
    assert_eq!(json["checklist"][0]["id"], "renderer_wgpu");
    assert_eq!(json["checklist"][0]["status"], "pass");
    assert_eq!(json["checklist"][2]["status"], "fail");
    assert_eq!(json["checklist"][2]["notes"], "title bar smeared");
    assert_eq!(json["checklist"][1]["status"], "untested");
    assert_eq!(json["checklist"].as_array().unwrap().len(), CHECKS.len());
    if let Some(home) = std::env::var_os("HOME").and_then(|h| h.into_string().ok()) {
        assert!(!text.contains(&home), "no home path in the result file");
    }
    assert!(!path.with_extension("json.tmp").exists());
}

#[test]
fn only_the_newest_readings_are_kept() {
    let mut recorder = Recorder::new();
    for i in 0..250 {
        recorder.note_reading(ReflowReading {
            long_text: i % 2 == 0,
            height: i as f32,
            gap: 4.0,
            scale: 1.0,
        });
    }
    let result = recorder.finish(UNIX_EPOCH, false, report(), DisplayInfo::default());
    assert_eq!(result.reflow_readings.len(), MAX_REFLOW_READINGS);
    assert!(result.reflow_readings_truncated);
    assert_eq!(result.reflow_readings.last().unwrap().height, 249.0);
}

#[test]
fn help_usage_lists_every_check_kind() {
    let usage = crate::help::HELP
        .lines()
        .find_map(|line| line.trim().strip_prefix("voidview --live-check "))
        .and_then(|rest| rest.split(' ').next())
        .unwrap();
    let mut listed: Vec<_> = usage.split('|').collect();
    let mut kinds: Vec<_> = CheckKind::ALL.iter().map(|kind| kind.name()).collect();
    listed.sort_unstable();
    kinds.sort_unstable();
    assert_eq!(listed, kinds);
}

#[test]
fn history_picker_result_discards_notes() {
    let mut recorder = Recorder::for_kind(CheckKind::HistoryPicker);
    recorder.set_status(0, CheckStatus::Pass);
    recorder.set_notes(0, "private history fixture");
    let result = recorder.finish(UNIX_EPOCH, true, report(), DisplayInfo::default());
    assert_eq!(result.check, "history-picker");
    assert_eq!(result.checklist[0].status, CheckStatus::Pass);
    assert!(result.checklist.iter().all(|entry| entry.notes.is_empty()));
    assert!(
        !serde_json::to_string(&result)
            .unwrap()
            .contains("private history fixture")
    );
}
