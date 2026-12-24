//! The licenses that must reach the user are there, and ship beside the app.
use std::collections::HashSet;
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(path: impl AsRef<Path>) -> String {
    let path = path.as_ref();
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The files the release copies beside the app.
fn shipped() -> Vec<String> {
    let release = read(root().join(".github/workflows/release.yml"));
    let mut lines = release
        .lines()
        .skip_while(|line| line.trim() != "extra-files: |");
    let depth = |line: &str| line.len() - line.trim_start().len();
    let key = depth(lines.next().expect("extra-files"));
    lines
        .take_while(|line| depth(line) > key)
        .map(|line| line.trim().to_owned())
        .collect()
}

/// The folder of a Git dependency, where Cargo keeps it on this computer.
fn package(name: &str) -> PathBuf {
    let output = std::process::Command::new(env!("CARGO"))
        .args(["metadata", "--format-version", "1", "--locked"])
        .current_dir(root())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let metadata = String::from_utf8(output.stdout).unwrap();
    let end = format!("/{name}/Cargo.toml");
    metadata
        .split("\"manifest_path\":\"")
        .skip(1)
        .map(|rest| rest.split('"').next().unwrap().replace("\\\\", "/"))
        .find_map(|path| path.strip_suffix(&end).map(|at| Path::new(at).join(name)))
        .unwrap_or_else(|| panic!("{name} is not a dependency"))
}

#[test]
fn the_notices_ship_beside_the_app() {
    let shipped = shipped();
    let mut names = HashSet::new();
    for file in &shipped {
        assert!(!read(root().join(file)).trim().is_empty(), "{file}");
        // All go in one folder.
        let name = Path::new(file).file_name().unwrap();
        assert!(names.insert(name.to_owned()), "two files named {file}");
    }
    for file in ["LICENSE", "THIRD-PARTY-NOTICES.txt"] {
        assert!(shipped.iter().any(|name| name == file), "{file}");
    }
    assert!(read(root().join("LICENSE")).contains("Mozilla Public License"));
    let notices = read(root().join("THIRD-PARTY-NOTICES.txt"));
    for part in [
        "Tabler Icons",
        "MIT License",
        "Paweł Kuna",
        "The above copyright notice and this permission notice shall be included",
        "WITHOUT WARRANTY OF ANY KIND",
        "Gerard D.C. Kuiken",
        "notice are preserved",
        "UNICODE LICENSE V3",
        "Community Data License Agreement - Permissive - Version 2.0",
    ] {
        assert!(notices.contains(part), "{part}");
    }
}

#[test]
fn every_font_in_the_app_ships_its_license() {
    let shipped = shipped();
    let words = |text: String| text.split_whitespace().collect::<Vec<_>>().join(" ");
    // The fonts of the sheets, and the one of the app's own window.
    let sheets = package("nosos-text").join("fonts");
    let mut families = HashSet::from(["Alexandria".to_owned()]);
    for file in std::fs::read_dir(&sheets).unwrap() {
        let name = file.unwrap().file_name().into_string().unwrap();
        if let Some(font) = name.strip_suffix(".ttf") {
            let family = font.split('-').next().unwrap();
            // Liberation Sans, Serif and Mono have one license.
            let family = if family.starts_with("Liberation") {
                "Liberation"
            } else {
                family
            };
            families.insert(family.to_owned());
        }
    }
    assert!(families.len() > 1, "no fonts in {}", sheets.display());
    for family in &families {
        let name = format!("{family}-OFL.txt");
        let ours = words(read(root().join("docs/font-licenses").join(&name)));
        assert_eq!(ours, words(read(sheets.join(&name))), "{name} is old");
    }
    // On Linux winit draws window frames with a font of its own.
    if read(root().join("Cargo.lock")).contains("name = \"sctk-adwaita\"") {
        families.insert("Cantarell".to_owned());
    }
    let notices = read(root().join("THIRD-PARTY-NOTICES.txt"));
    for family in families {
        let name = format!("{family}-OFL.txt");
        let path = format!("docs/font-licenses/{name}");
        assert!(shipped.contains(&path), "{path} does not ship");
        assert!(notices.contains(&name), "{name} is not in the notices");
        let text = read(root().join(&path));
        assert!(text.starts_with("Copyright") || family == "Liberation");
        assert!(text.contains("SIL OPEN FONT LICENSE Version 1.1"), "{path}");
    }
}
