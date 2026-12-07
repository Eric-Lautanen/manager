//! Headless golden renders. Fonts are bundled, the source is scripted and the clock is fixed,
//! so the bytes are identical on every OS (barring a font-rasteriser change, which should be an
//! intentional golden update).

use manager::app::render_headless;
use std::fs;
use std::path::PathBuf;

#[test]
fn processes_dark_matches_the_committed_golden() {
    let out = std::env::temp_dir().join(format!("manager-golden-{}.ppm", std::process::id()));
    let args: Vec<String> = [
        "view=processes",
        "theme=dark",
        "source=fake:steady",
        "size=320x180",
        out.to_str().expect("temp path"),
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    render_headless(&args).expect("render");
    let got = fs::read(&out).expect("rendered ppm");
    let expected_path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden/processes-dark.ppm");
    let expected = fs::read(expected_path).expect("committed golden ppm");
    assert_eq!(got, expected, "golden render drifted");
    let _ = fs::remove_file(out);
}

#[test]
fn two_renders_are_byte_identical() {
    let dir = std::env::temp_dir();
    let a = dir.join(format!("manager-render-a-{}.ppm", std::process::id()));
    let b = dir.join(format!("manager-render-b-{}.ppm", std::process::id()));
    for path in [&a, &b] {
        let args: Vec<String> = ["source=fake:churn", "size=160x90", path.to_str().unwrap()]
            .iter()
            .map(|s| s.to_string())
            .collect();
        render_headless(&args).expect("render");
    }
    assert_eq!(fs::read(&a).unwrap(), fs::read(&b).unwrap());
    let _ = fs::remove_file(a);
    let _ = fs::remove_file(b);
}
