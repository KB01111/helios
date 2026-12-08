//! The golden tiling fixtures shared with the hub's C# `TilingWorkspace` (`tests/fixtures/tiling`). The C# side
//! wrote each step's `expect`; this port must reproduce every one exactly.

use std::path::PathBuf;

use helios_tiling::{Direction, Layout, Rect, Workspace};
use serde_json::{Value, json};

fn folder() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../tests/fixtures/tiling")
}

fn direction(step: &Value) -> Direction {
    serde_json::from_value(step["direction"].clone()).expect("direction")
}

fn id(window: Option<u64>) -> Value {
    window.map_or(Value::Null, |w| json!(w))
}

fn run(workspace: &mut Workspace, step: &Value) -> Value {
    let window = |key: &str| step[key].as_u64().expect("window id");
    match step["op"].as_str().expect("op") {
        "add" => json!(workspace.add(window("window"))),
        "remove" => json!(workspace.remove(window("window"))),
        "focus" => json!(workspace.focus(window("window"))),
        "swap" => json!(workspace.swap(window("first"), window("second"))),
        "swapDirection" => json!(workspace.swap_direction(direction(step))),
        "resize" => json!(workspace.resize(direction(step))),
        "toggleFullscreen" => json!(workspace.toggle_fullscreen()),
        "neighbor" => id(workspace.neighbor(direction(step))),
        "windowAt" => {
            let coordinate = |key: &str| i32::try_from(step[key].as_i64().expect(key)).expect(key);
            id(workspace.window_at(coordinate("x"), coordinate("y"), None))
        }
        "state" => json!({
            "windows": workspace.windows(),
            "focused": id(workspace.focused()),
            "fullscreen": id(workspace.fullscreen()),
        }),
        "arrange" => {
            let area: Vec<i32> = serde_json::from_value(step["area"].clone()).expect("area");
            let gap = |key: &str| i32::try_from(step[key].as_i64().expect(key)).expect(key);
            let placements =
                workspace.arrange(Rect::new(area[0], area[1], area[2], area[3]), gap("inner"), gap("outer"));
            Value::Array(
                placements
                    .iter()
                    .map(|p| json!([p.window, p.rect.x, p.rect.y, p.rect.width, p.rect.height, p.on_screen]))
                    .collect(),
            )
        }
        other => panic!("unknown op {other}"),
    }
}

#[test]
fn every_fixture_matches_the_csharp_reference() {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(folder())
        .expect("tests/fixtures/tiling")
        .map(|entry| entry.expect("entry").path())
        .filter(|path| path.extension().is_some_and(|e| e == "json"))
        .collect();
    paths.sort();
    assert!(!paths.is_empty(), "no fixtures");
    let mut steps_checked = 0;
    for path in paths {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        let fixture: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let layout: Layout = serde_json::from_value(fixture["layout"].clone()).expect("layout");
        let mut workspace = Workspace::new(layout);
        for (index, step) in fixture["steps"].as_array().expect("steps").iter().enumerate() {
            let expected = step.get("expect").unwrap_or_else(|| panic!("{name} step {index} has no expect"));
            let actual = run(&mut workspace, step);
            assert_eq!(&actual, expected, "{name} step {index}: {step}");
            steps_checked += 1;
        }
    }
    assert!(steps_checked > 50, "only {steps_checked} steps checked");
}
