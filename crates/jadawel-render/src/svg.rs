// SPDX-License-Identifier: MPL-2.0
//! Icons and drawings as SVG. Only plain shapes are drawn from them: a file with text, with
//! links or with effects that can take very long is left to the PNG that Office puts beside
//! it.
use resvg::usvg::{roxmltree, Options, Tree};
use tiny_skia::{Pixmap, Transform};

const MAX_BYTES: usize = 1024 * 1024;
const MAX_ELEMENTS: usize = 3_000;
const MAX_DEPTH: usize = 64;
/// Each of these needs a layer of its own.
const MAX_LAYERS: usize = 100;

/// Whether the file looks like SVG.
pub(crate) fn is_svg(bytes: &[u8]) -> bool {
    let start = &bytes[..bytes.len().min(4096)];
    let has = |mark: &[u8]| start.windows(mark.len()).any(|part| part == mark);
    has(b"<svg") || has(b":svg")
}

/// The drawing with this many pixels on its longer side.
pub(crate) fn draw(bytes: &[u8], edge: u32) -> Option<Pixmap> {
    if bytes.len() > MAX_BYTES || !is_svg(bytes) {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?;
    if !is_plain(text) {
        return None;
    }
    let tree = Tree::from_str(text, &Options::default()).ok()?;
    let (w, h) = (tree.size().width(), tree.size().height());
    let scale = edge as f32 / w.max(h);
    let side = |length: f32| ((length * scale).round() as u32).clamp(1, edge);
    let mut pixels = Pixmap::new(side(w), side(h))?;
    let to_pixels = Transform::from_scale(pixels.width() as f32 / w, pixels.height() as f32 / h);
    resvg::render(&tree, to_pixels, &mut pixels.as_mut());
    Some(pixels)
}

fn is_plain(text: &str) -> bool {
    if text.contains("<!ENTITY") {
        return false;
    }
    let options = roxmltree::ParsingOptions {
        allow_dtd: true,
        nodes_limit: 100_000,
        ..Default::default()
    };
    let Ok(doc) = roxmltree::Document::parse_with_options(text, options) else {
        return false;
    };
    if doc.root_element().tag_name().name() != "svg" {
        return false;
    }
    let (mut elements, mut layers) = (0, 0);
    for node in doc.descendants().filter(|n| n.is_element()) {
        elements += 1;
        if elements > MAX_ELEMENTS || node.ancestors().count() > MAX_DEPTH {
            return false;
        }
        let is_known = match node.tag_name().name() {
            "svg" | "g" | "path" | "rect" | "circle" | "ellipse" | "line" | "polyline"
            | "polygon" | "defs" | "clipPath" | "linearGradient" | "radialGradient" | "stop"
            | "title" | "desc" | "metadata" => true,
            "style" => is_plain_style(node.text().unwrap_or_default()),
            // What other programs wrote for themselves is not drawn.
            _ => node.ancestors().any(|n| n.tag_name().name() == "metadata"),
        };
        if !is_known || !node.attribute("style").is_none_or(is_plain_style) {
            return false;
        }
        for name in ["clip-path", "opacity"] {
            layers += usize::from(node.attribute(name).is_some());
        }
        let slow = |name: &str| {
            matches!(name, "mask" | "filter" | "mix-blend-mode") || name.starts_with("marker")
        };
        if node.attributes().any(|a| slow(a.name())) {
            return false;
        }
    }
    layers <= MAX_LAYERS
}

/// A style that only has colors and lines.
fn is_plain_style(style: &str) -> bool {
    let marks = [
        "mask",
        "filter",
        "clip-path",
        "mix-blend",
        "isolation",
        "marker",
        "@",
    ];
    let has_layers = (style.match_indices("opacity")).any(|(at, _)| !style[..at].ends_with('-'));
    !has_layers && !marks.iter().any(|mark| style.contains(mark))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn svg(inside: &str) -> String {
        format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 10">{inside}</svg>"#)
    }

    #[test]
    fn plain_shapes_are_drawn_at_any_size() {
        let icon = svg(r##"<g><rect width="10" height="10" style="fill:#ff0000"/></g>"##);
        for edge in [64, 512] {
            let pixels = draw(icon.as_bytes(), edge).unwrap();
            assert_eq!((pixels.width(), pixels.height()), (edge, edge / 2));
            let at = |x: u32| pixels.pixel(x, edge / 4).unwrap();
            assert_eq!((at(edge / 4).red(), at(edge / 4).green()), (255, 0));
            assert_eq!(at(edge * 3 / 4).alpha(), 0);
        }
    }

    #[test]
    fn what_can_take_long_or_read_files_is_not_drawn() {
        for inside in [
            r#"<text x="1" y="5">Hi</text>"#,
            r#"<image href="C:/secret.png" width="9" height="9"/>"#,
            r##"<use href="#a"/>"##,
            r#"<filter id="f"><feTurbulence/></filter>"#,
            r#"<rect width="9" height="9" style="opacity:.5"/>"#,
            r#"<style>@import url(a.css);</style>"#,
            r#"<foreignObject/>"#,
        ] {
            assert!(draw(svg(inside).as_bytes(), 64).is_none(), "{inside}");
        }
        let many = "<g/>".repeat(MAX_ELEMENTS);
        let deep = "<g>".repeat(MAX_DEPTH) + &"</g>".repeat(MAX_DEPTH);
        for inside in [many, deep] {
            assert!(draw(svg(&inside).as_bytes(), 64).is_none());
        }
        let entity = r#"<!DOCTYPE svg [<!ENTITY a "b">]><svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 9 9"/>"#;
        assert!(draw(entity.as_bytes(), 64).is_none());
        assert!(draw(b"\x89PNG", 64).is_none());
    }
}
