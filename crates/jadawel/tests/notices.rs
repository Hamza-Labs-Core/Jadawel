//! The licenses that must reach the user are there, and ship beside the app.
use std::path::Path;

#[test]
fn the_notices_ship_beside_the_app() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let read = |file: &str| std::fs::read_to_string(root.join(file)).unwrap();
    let release = read(".github/workflows/release.yml");
    let shipped: Vec<_> = release
        .lines()
        .map(str::trim)
        .skip_while(|line| *line != "extra-files: |")
        .skip(1)
        .take(2)
        .collect();
    assert_eq!(shipped, ["LICENSE", "THIRD-PARTY-NOTICES.txt"]);
    assert!(read("LICENSE").contains("Mozilla Public License"));
    let notices = read("THIRD-PARTY-NOTICES.txt");
    for part in [
        "Tabler Icons",
        "MIT License",
        "Paweł Kuna",
        "The above copyright notice and this permission notice shall be included",
        "WITHOUT WARRANTY OF ANY KIND",
    ] {
        assert!(notices.contains(part), "{part}");
    }
}
