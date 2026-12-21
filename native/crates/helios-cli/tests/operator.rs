use serde_json::Value;
use std::process::Command;

fn cli(args: &[&str], dir: &std::path::Path, success: bool) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_helios"))
        .arg("--data-dir")
        .arg(dir)
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(output.status.success(), success, "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn status_and_doctor_are_machine_readable_and_read_only() {
    let dir = std::env::temp_dir().join(format!("helios-status-{}", std::process::id()));
    assert!(cli(&["status"], &dir, true).get("core").is_some());
    let report = cli(&["doctor"], &dir, true);
    assert_eq!(report["themeReadable"], false);
    assert_eq!(report["shellStartupSettings"], "missing");
    assert!(!dir.exists());
}

#[test]
fn doctor_reports_invalid_startup_without_overwriting_user_files() {
    let dir = std::env::temp_dir().join(format!("helios-doctor-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let state = dir.join("shell-state.json");
    std::fs::write(&state, "{").unwrap();
    assert_eq!(cli(&["doctor"], &dir, true)["shellStartupSettings"], "invalid JSON object");
    let bad = r#"{"replaceTaskbar":"yes"}"#;
    std::fs::write(&state, bad).unwrap();
    // Never let --fix discover a developer's real recovery guard beside the CLI.
    let exe = dir.join("helios.exe");
    std::fs::copy(env!("CARGO_BIN_EXE_helios"), &exe).unwrap();
    let output = Command::new(exe).arg("--data-dir").arg(&dir).args(["doctor", "--fix", "--json"]).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["shellStartupSettings"], "invalid startup fields");
    assert_eq!(report["repair"]["createdMissingTheme"], true);
    assert_eq!(std::fs::read_to_string(&state).unwrap(), bad);
    std::fs::write(&state, "\u{feff}{}").unwrap();
    assert_eq!(cli(&["doctor"], &dir, true)["shellStartupSettings"], "readable");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn recover_without_guard_reports_failure_and_preserves_the_record() {
    // Isolate the executable too. A developer may have a live guard beside the original CLI.
    let dir = std::env::temp_dir().join(format!("helios-recover-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let exe = dir.join("helios.exe");
    std::fs::copy(env!("CARGO_BIN_EXE_helios"), &exe).unwrap();
    let record = dir.join("taskbar-guard.json");
    std::fs::write(&record, "retained").unwrap();
    let result = Command::new(exe).arg("--data-dir").arg(&dir).args(["--json", "recover"]).output().unwrap();
    assert_eq!(result.status.code(), Some(1));
    let body: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert!(body["error"].as_str().unwrap().contains("helios-guard.exe"));
    assert_eq!(std::fs::read_to_string(record).unwrap(), "retained");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn theme_round_trip_invalid_import_and_sanitized_export() {
    let dir = std::env::temp_dir().join(format!("helios-roundtrip-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let file = dir.join("theme.json");
    let backup = dir.join("backup.json");
    let bad = dir.join("bad.json");
    let zip = dir.join("report.zip");
    let path = backup.to_str().unwrap();
    cli(&["theme", "set", "Ink"], &dir, true);
    cli(&["theme", "export", path], &dir, true);
    cli(&["theme", "set", "Blue Space"], &dir, true);
    assert_eq!(cli(&["theme", "import", path], &dir, true)["name"], "Ink");
    let before = std::fs::read(&file).unwrap();
    std::fs::write(&bad, "invalid").unwrap();
    assert!(cli(&["theme", "import", bad.to_str().unwrap()], &dir, false)["error"].is_string());
    assert_eq!(std::fs::read(file).unwrap(), before);
    std::fs::write(dir.join("shell-crash.log"), r#"{"event":"panic","thread":"ui","message":"private-marker"}"#)
        .unwrap();
    cli(&["diag", "export", zip.to_str().unwrap()], &dir, true);
    let mut archive = zip::ZipArchive::new(std::fs::File::open(&zip).unwrap()).unwrap();
    assert_eq!(archive.len(), 3);
    for i in 0..archive.len() {
        let entry = archive.by_index(i).unwrap();
        let name = entry.name().unwrap().into_owned();
        let value: Value = serde_json::from_reader(entry).unwrap();
        assert!(!value.to_string().contains("private-marker"));
        if name == "crashes.json" {
            assert_eq!(value["ui"], 1);
        }
    }
    drop(archive);
    std::fs::remove_dir_all(dir).unwrap();
}
