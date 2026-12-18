//! Diagrams for the product explainer. Claude describes a diagram as nodes
//! and edges; this lays it out in layers and draws it as SVG, which macOS
//! then rasterises (`qlmanage`) so the app can show it like any screenshot.
//! No graph tooling needs to be installed.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Node {
    pub id: String,
    pub label: String,
    /// actor | screen | service | data | external
    #[serde(default)]
    pub kind: String,
    /// added | changed | removed | unchanged
    #[serde(default)]
    pub change: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Edge {
    pub from: String,
    pub to: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub change: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Diagram {
    #[serde(default)]
    pub title: String,
    /// down | right
    #[serde(default)]
    pub direction: String,
    #[serde(default)]
    pub nodes: Vec<Node>,
    #[serde(default)]
    pub edges: Vec<Edge>,
    #[serde(default)]
    pub caption: String,
}

// Kanagawa, matching the app.
const BG: &str = "#1F1F28";
const TEXT: &str = "#DCD7BA";
const MUTED: &str = "#8A897F";

/// (stroke, fill) for a change kind.
fn colors(change: &str) -> (&'static str, &'static str) {
    match change {
        "added" => ("#98BB6C", "#2B3328"),
        "changed" => ("#E6C384", "#3A3524"),
        "removed" => ("#E46876", "#43242B"),
        _ => ("#54546D", "#2A2A37"),
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// Break a label into lines of at most `width` characters, on spaces.
fn wrap(label: &str, width: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for word in label.split_whitespace() {
        match lines.last_mut() {
            Some(line) if line.chars().count() + 1 + word.chars().count() <= width => {
                line.push(' ');
                line.push_str(word);
            }
            _ => lines.push(word.to_string()),
        }
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

const CHAR_W: f32 = 7.6;
const LINE_H: f32 = 18.0;

struct Placed {
    lines: Vec<String>,
    w: f32,
    h: f32,
    x: f32,
    y: f32,
    layer: usize,
}

impl Placed {
    fn center(&self) -> (f32, f32) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }
}

/// Which layer each node sits in: one past its furthest predecessor. Edges
/// that would close a cycle are ignored for layering (they are still drawn).
fn layers(count: usize, edges: &[(usize, usize)]) -> Vec<usize> {
    // Depth-first search marks edges back to a node still being visited.
    fn visit(n: usize, edges: &[(usize, usize)], state: &mut [u8], back: &mut Vec<bool>) {
        state[n] = 1;
        for (i, &(from, to)) in edges.iter().enumerate() {
            if from != n {
                continue;
            }
            match state[to] {
                0 => visit(to, edges, state, back),
                1 => back[i] = true,
                _ => {}
            }
        }
        state[n] = 2;
    }
    let mut state = vec![0u8; count];
    let mut back = vec![false; edges.len()];
    for n in 0..count {
        if state[n] == 0 {
            visit(n, edges, &mut state, &mut back);
        }
    }
    let mut layer = vec![0usize; count];
    for _ in 0..count {
        for (i, &(from, to)) in edges.iter().enumerate() {
            if !back[i] && from != to {
                layer[to] = layer[to].max(layer[from] + 1);
            }
        }
    }
    layer
}

/// Draw the diagram. Returns the SVG and its (width, height).
pub fn svg(diagram: &Diagram) -> (String, (f32, f32)) {
    let right = diagram.direction == "right";
    let index: HashMap<&str, usize> =
        diagram.nodes.iter().enumerate().map(|(i, n)| (n.id.as_str(), i)).collect();
    // Edges naming a node that does not exist are dropped rather than guessed at.
    let edges: Vec<(usize, usize, &Edge)> = diagram
        .edges
        .iter()
        .filter_map(|e| Some((*index.get(e.from.as_str())?, *index.get(e.to.as_str())?, e)))
        .collect();
    let pairs: Vec<(usize, usize)> = edges.iter().map(|(a, b, _)| (*a, *b)).collect();
    let layer_of = layers(diagram.nodes.len(), &pairs);

    // An edge that skips layers would run straight through whatever sits
    // between. Give it a small waypoint in each layer it crosses, laid out
    // like a node, so it is routed around them.
    let mut layer_all = layer_of.clone();
    let mut links: Vec<(usize, usize)> = Vec::new();
    let mut routes: Vec<Vec<usize>> = Vec::new();
    for &(from, to) in &pairs {
        let mut route = Vec::new();
        let mut previous = from;
        if layer_of[to] > layer_of[from] {
            for layer in layer_of[from] + 1..layer_of[to] {
                let waypoint = layer_all.len();
                layer_all.push(layer);
                links.push((previous, waypoint));
                route.push(waypoint);
                previous = waypoint;
            }
        }
        links.push((previous, to));
        routes.push(route);
    }

    let mut placed: Vec<Placed> = diagram
        .nodes
        .iter()
        .zip(&layer_of)
        .map(|(node, &layer)| {
            let lines = wrap(&node.label, 22);
            let longest = lines.iter().map(|l| l.chars().count()).max().unwrap_or(0) as f32;
            Placed {
                w: (longest * CHAR_W + 32.0).max(120.0),
                h: lines.len() as f32 * LINE_H + 22.0,
                lines,
                x: 0.0,
                y: 0.0,
                layer,
            }
        })
        .collect();
    placed.extend(layer_all[diagram.nodes.len()..].iter().map(|&layer| Placed {
        lines: Vec::new(),
        w: 22.0,
        h: 22.0,
        x: 0.0,
        y: 0.0,
        layer,
    }));

    // Order within each layer: near the average position of what feeds it.
    let depth = layer_all.iter().copied().max().map(|m| m + 1).unwrap_or(0);
    let mut rows: Vec<Vec<usize>> = vec![Vec::new(); depth];
    for (i, &layer) in layer_all.iter().enumerate() {
        rows[layer].push(i);
    }
    let mut slot = vec![0f32; placed.len()];
    for layer in 0..depth {
        if layer > 0 {
            let key = |n: usize| {
                let feeds: Vec<f32> = links
                    .iter()
                    .filter(|(from, to)| *to == n && layer_all[*from] < layer)
                    .map(|(from, _)| slot[*from])
                    .collect();
                if feeds.is_empty() { f32::MAX } else { feeds.iter().sum::<f32>() / feeds.len() as f32 }
            };
            rows[layer].sort_by(|a, b| key(*a).partial_cmp(&key(*b)).unwrap_or(std::cmp::Ordering::Equal));
        }
        let n = rows[layer].len() as f32;
        for (i, &node) in rows[layer].iter().enumerate() {
            // Spread evenly over 0..1 so layers of different sizes line up.
            slot[node] = (i as f32 + 0.5) / n;
        }
    }

    // Coordinates. "Along" is the direction the layers advance in.
    let (gap_along, gap_across, margin) = (if right { 96.0 } else { 62.0 }, if right { 26.0 } else { 34.0 }, 24.0);
    let along = |p: &Placed| if right { p.w } else { p.h };
    let across = |p: &Placed| if right { p.h } else { p.w };
    let row_extent: Vec<f32> = rows
        .iter()
        .map(|row| row.iter().map(|&n| across(&placed[n])).sum::<f32>() + gap_across * row.len().saturating_sub(1) as f32)
        .collect();
    let widest = row_extent.iter().copied().fold(0.0, f32::max);
    let mut at = margin;
    for (layer, row) in rows.iter().enumerate() {
        let thick = row.iter().map(|&n| along(&placed[n])).fold(0.0, f32::max);
        let mut cursor = margin + (widest - row_extent[layer]) / 2.0;
        for &n in row {
            let (a, c) = (along(&placed[n]), across(&placed[n]));
            let start_along = at + (thick - a) / 2.0;
            if right {
                placed[n].x = start_along;
                placed[n].y = cursor;
            } else {
                placed[n].x = cursor;
                placed[n].y = start_along;
            }
            cursor += c + gap_across;
        }
        at += thick + gap_along;
    }
    let extent_along = (at - gap_along + margin).max(2.0 * margin);
    let extent_across = widest + 2.0 * margin;

    // Legend, only for the kinds of change that appear.
    let used: Vec<&str> = ["added", "changed", "removed"]
        .into_iter()
        .filter(|kind| {
            diagram.nodes.iter().any(|n| n.change == *kind) || diagram.edges.iter().any(|e| e.change == *kind)
        })
        .collect();
    let legend_h = if used.is_empty() { 0.0 } else { 34.0 };
    // Edges that point back up the flow loop around the outside.
    let loops = edges.iter().any(|(from, to, _)| layer_of[*to] <= layer_of[*from]);
    let room = if loops { 70.0 } else { 0.0 };
    let (mut width, mut height) =
        if right { (extent_along, extent_across + room) } else { (extent_across + room, extent_along) };
    width = width.max(used.len() as f32 * 100.0 + 2.0 * margin);
    height += legend_h;

    let mut out = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" viewBox="0 0 {width} {height}" font-family="-apple-system, Helvetica Neue, Helvetica, Arial, sans-serif" font-size="13">
<rect width="100%" height="100%" fill="{BG}"/>
<defs>
"#
    );
    for (name, color) in [("plain", MUTED), ("added", colors("added").0), ("changed", colors("changed").0), ("removed", colors("removed").0)] {
        out.push_str(&format!(
            r#"<marker id="arrow-{name}" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse"><path d="M0,0 L10,5 L0,10 z" fill="{color}"/></marker>
"#
        ));
    }
    out.push_str("</defs>\n");

    // Edges first, so nodes sit on top of them.
    let gutter = if right { extent_across + 30.0 } else { extent_across + 40.0 };
    let mut labels = String::new();
    for (number, ((from, to, edge), route)) in edges.iter().zip(&routes).enumerate() {
        let (a, b) = (&placed[*from], &placed[*to]);
        let forward = b.layer > a.layer;
        let ((x1, y1), (x2, y2)) = match (right, forward) {
            (false, true) => ((a.center().0, a.y + a.h), (b.center().0, b.y)),
            (true, true) => ((a.x + a.w, a.center().1), (b.x, b.center().1)),
            // Backwards or sideways: leave and arrive on the far side.
            (false, false) => ((a.x + a.w, a.center().1), (b.x + b.w, b.center().1)),
            (true, false) => ((a.center().0, a.y + a.h), (b.center().0, b.y + b.h)),
        };
        // The points the edge passes through, then a curve between each pair
        // that leaves and arrives along the direction of flow.
        let mut points = vec![(x1, y1)];
        points.extend(route.iter().map(|&w| placed[w].center()));
        points.push((x2, y2));
        let curve = |p: (f32, f32), q: (f32, f32)| match (right, forward) {
            (false, true) => ((p.0, (p.1 + q.1) / 2.0), (q.0, (p.1 + q.1) / 2.0)),
            (true, true) => (((p.0 + q.0) / 2.0, p.1), ((p.0 + q.0) / 2.0, q.1)),
            // Swing out past every node, into the gutter kept for this.
            (false, false) => ((gutter, p.1), (gutter, q.1)),
            (true, false) => ((p.0, gutter), (q.0, gutter)),
        };
        let mut path = format!("M{x1:.1},{y1:.1}");
        for pair in points.windows(2) {
            let (c1, c2) = curve(pair[0], pair[1]);
            path.push_str(&format!(" C{:.1},{:.1} {:.1},{:.1} {:.1},{:.1}", c1.0, c1.1, c2.0, c2.1, pair[1].0, pair[1].1));
        }
        // The label goes on the first stretch, next to where the edge starts.
        let (x2, y2) = points[1];
        let (c1, c2) = curve(points[0], points[1]);
        let name = match edge.change.as_str() {
            kind @ ("added" | "changed" | "removed") => kind,
            _ => "plain",
        };
        let color = if name == "plain" { MUTED } else { colors(name).0 };
        let dash = if name == "removed" { r#" stroke-dasharray="6 4""# } else { "" };
        out.push_str(&format!(
            r#"<path d="{path}" fill="none" stroke="{color}" stroke-width="1.6"{dash} marker-end="url(#arrow-{name})"/>
"#
        ));
        if !edge.label.trim().is_empty() {
            // Along the curve: halfway for the first edge out of a node,
            // further along for each one after, so their labels fan apart.
            let earlier = edges[..number].iter().filter(|(other, _, e)| other == from && !e.label.trim().is_empty()).count();
            let t = (0.5 + 0.22 * earlier as f32).min(0.86);
            let at = |a: f32, b: f32, c: f32, d: f32| {
                let u = 1.0 - t;
                u * u * u * a + 3.0 * u * u * t * b + 3.0 * u * t * t * c + t * t * t * d
            };
            let mx = at(x1, c1.0, c2.0, x2);
            let my = at(y1, c1.1, c2.1, y2);
            let lines = wrap(&edge.label, 26);
            let w = lines.iter().map(|l| l.chars().count()).max().unwrap_or(0) as f32 * 6.6 + 12.0;
            let h = lines.len() as f32 * 15.0 + 6.0;
            labels.push_str(&format!(
                r#"<rect x="{:.1}" y="{:.1}" width="{w:.1}" height="{h:.1}" rx="4" fill="{BG}" opacity="0.92"/>
"#,
                mx - w / 2.0,
                my - h / 2.0
            ));
            for (i, line) in lines.iter().enumerate() {
                labels.push_str(&format!(
                    r#"<text x="{mx:.1}" y="{:.1}" text-anchor="middle" font-size="11.5" fill="{}">{}</text>
"#,
                    my - h / 2.0 + 14.0 + i as f32 * 15.0,
                    if name == "plain" { MUTED } else { color },
                    escape(line)
                ));
            }
        }
    }

    for (node, p) in diagram.nodes.iter().zip(&placed) {
        let (stroke, fill) = colors(&node.change);
        let dash = if node.change == "removed" { r#" stroke-dasharray="6 4""# } else { "" };
        // People are pills; everything else is a rounded box.
        let radius = if node.kind == "actor" { p.h / 2.0 } else { 7.0 };
        out.push_str(&format!(
            r#"<rect x="{:.1}" y="{:.1}" width="{:.1}" height="{:.1}" rx="{radius:.1}" fill="{fill}" stroke="{stroke}" stroke-width="1.6"{dash}/>
"#,
            p.x, p.y, p.w, p.h
        ));
        match node.kind.as_str() {
            // A store gets a second line near the top, like a cylinder's lip.
            "data" => out.push_str(&format!(
                r#"<path d="M{:.1},{:.1} h{:.1}" stroke="{stroke}" stroke-width="1.2" opacity="0.7"/>
"#,
                p.x + 1.0,
                p.y + 6.0,
                p.w - 2.0
            )),
            // Something outside the product is drawn with a dotted inner edge.
            "external" => out.push_str(&format!(
                r#"<rect x="{:.1}" y="{:.1}" width="{:.1}" height="{:.1}" rx="5" fill="none" stroke="{stroke}" stroke-width="1" stroke-dasharray="2 3" opacity="0.8"/>
"#,
                p.x + 4.0,
                p.y + 4.0,
                p.w - 8.0,
                p.h - 8.0
            )),
            _ => {}
        }
        let top = p.y + (p.h - p.lines.len() as f32 * LINE_H) / 2.0 + 13.5;
        for (i, line) in p.lines.iter().enumerate() {
            out.push_str(&format!(
                r#"<text x="{:.1}" y="{:.1}" text-anchor="middle" fill="{TEXT}"{}>{}</text>
"#,
                p.center().0,
                top + i as f32 * LINE_H,
                if node.change == "removed" { r#" text-decoration="line-through""# } else { "" },
                escape(line)
            ));
        }
    }
    out.push_str(&labels);

    let mut x = margin;
    for kind in used {
        let (stroke, fill) = colors(kind);
        out.push_str(&format!(
            r#"<rect x="{x:.1}" y="{:.1}" width="14" height="14" rx="3" fill="{fill}" stroke="{stroke}" stroke-width="1.4"/>
<text x="{:.1}" y="{:.1}" font-size="11.5" fill="{MUTED}">{kind}</text>
"#,
            height - 26.0,
            x + 20.0,
            height - 15.0
        ));
        x += 100.0;
    }
    out.push_str("</svg>\n");
    (out, (width, height))
}

/// Write the diagram to `dir` as SVG and PNG; returns the PNG. The name is a
/// hash of the drawing, so an unchanged diagram is not rendered twice.
pub fn render(diagram: &Diagram, dir: &Path) -> Option<PathBuf> {
    if diagram.nodes.is_empty() {
        return None;
    }
    let (text, (width, height)) = svg(diagram);
    let hash = text
        .bytes()
        .fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3));
    std::fs::create_dir_all(dir).ok()?;
    let source = dir.join(format!("diagram-{hash:016x}.svg"));
    let png = dir.join(format!("diagram-{hash:016x}.svg.png"));
    if png.exists() {
        return Some(png);
    }
    // Quick Look thumbnails are square and crop anything that is not, so
    // the drawing is centred on a square canvas and cut back out afterwards.
    let side = width.max(height).ceil();
    let inner = text.replacen("<svg ", &format!(r#"<svg x="{:.1}" y="{:.1}" "#, (side - width) / 2.0, (side - height) / 2.0), 1);
    let square = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{side}" height="{side}" viewBox="0 0 {side} {side}">
<rect width="100%" height="100%" fill="{BG}"/>
{inner}</svg>
"#
    );
    std::fs::write(&source, square).ok()?;
    // Twice the drawing's size, for sharp text.
    let pixels = (side * 2.0).clamp(256.0, 4096.0) as u32;
    let scale = pixels as f32 / side;
    let quiet = |command: &mut Command| {
        command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().ok()
    };
    let status = quiet(Command::new("qlmanage").args(["-t", "-s", &pixels.to_string(), "-o"]).arg(dir).arg(&source))?;
    if status.success() && png.exists() {
        // Centre crop back to the drawing: height first, then width.
        quiet(Command::new("sips").args([
            "-c",
            &((height * scale).floor() as u32).to_string(),
            &((width * scale).floor() as u32).to_string(),
        ]).arg(&png));
    }
    (status.success() && png.exists()).then_some(png)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn sample() -> Diagram {
        let node = |id: &str, label: &str, kind: &str, change: &str| Node {
            id: id.into(),
            label: label.into(),
            kind: kind.into(),
            change: change.into(),
        };
        let edge = |from: &str, to: &str, label: &str, change: &str| Edge {
            from: from.into(),
            to: to.into(),
            label: label.into(),
            change: change.into(),
        };
        Diagram {
            title: "Sending a birthday email".into(),
            direction: "down".into(),
            nodes: vec![
                node("cs", "CS operator", "actor", ""),
                node("page", "Birthday Emails setup page", "screen", "changed"),
                node("api", "Email setup API", "service", ""),
                node("order", "Send order <rule>", "service", "added"),
                node("db", "Templates", "data", ""),
                node("sg", "SendGrid", "external", ""),
                node("old", "Alphabetical list", "screen", "removed"),
            ],
            edges: vec![
                edge("cs", "page", "opens", ""),
                edge("page", "api", "lists templates", ""),
                edge("api", "order", "sorted by", "added"),
                edge("order", "db", "", ""),
                edge("api", "sg", "sends", ""),
                edge("page", "old", "", "removed"),
                edge("db", "api", "feeds back", ""),
                edge("api", "nowhere", "dropped", ""),
            ],
            caption: String::new(),
        }
    }

    /// Not a check: writes the sample to `$PR_TOUR_DIAGRAM_OUT` to look at.
    #[test]
    fn renders_the_sample_when_asked() {
        if let Some(dir) = std::env::var_os("PR_TOUR_DIAGRAM_OUT") {
            for direction in ["down", "right"] {
                let png = render(&Diagram { direction: direction.into(), ..sample() }, Path::new(&dir));
                println!("{direction}: {png:?}");
                assert!(png.is_some());
            }
        }
    }

    #[test]
    fn an_edge_that_skips_a_layer_is_routed_around_what_is_between() {
        let node = |id: &str| Node { id: id.into(), label: id.into(), ..Default::default() };
        let edge = |from: &str, to: &str| Edge { from: from.into(), to: to.into(), ..Default::default() };
        let diagram = Diagram {
            nodes: vec![node("a"), node("b"), node("c")],
            edges: vec![edge("a", "b"), edge("b", "c"), edge("a", "c")],
            ..Default::default()
        };
        let (text, _) = svg(&diagram);
        // a, b and c stack in one column; the a -> c edge must pass beside b.
        let paths: Vec<&str> = text.lines().filter(|l| l.starts_with("<path d=\"M") && l.contains("marker-end")).collect();
        assert_eq!(paths.len(), 3);
        let skipping = paths[2];
        assert_eq!(skipping.matches(" C").count(), 2, "two curves, through one waypoint");
        let num = |l: &str, key: &str| -> f32 {
            let at = l.find(key).unwrap() + key.len();
            l[at..].split('"').next().unwrap().parse().unwrap()
        };
        let b = text.lines().filter(|l| l.starts_with("<rect x=") && l.contains("stroke-width=\"1.6\"")).nth(1).unwrap();
        let (bx, bw) = (num(b, " x=\""), num(b, "width=\""));
        // The waypoint is the end of the first curve.
        let first = skipping.split(" C").nth(1).unwrap();
        let waypoint_x: f32 = first.split(' ').nth(2).unwrap().split(',').next().unwrap().parse().unwrap();
        assert!(waypoint_x < bx || waypoint_x > bx + bw, "waypoint {waypoint_x} is inside b ({bx}..{})", bx + bw);
    }

    #[test]
    fn wraps_labels_on_spaces() {
        assert_eq!(wrap("Birthday Emails setup page", 22), ["Birthday Emails setup", "page"]);
        assert_eq!(wrap("", 22), [""]);
        assert_eq!(wrap("Supercalifragilisticexpialidocious", 10).len(), 1, "a long word is not split");
    }

    #[test]
    fn layers_follow_the_edges_and_survive_cycles() {
        // 0 -> 1 -> 2, 0 -> 2, and 2 -> 0 closing a loop.
        assert_eq!(layers(3, &[(0, 1), (1, 2), (0, 2), (2, 0)]), [0, 1, 2]);
        assert_eq!(layers(2, &[(0, 0)]), [0, 0], "a self-loop does not push anything down");
        assert_eq!(layers(0, &[]), Vec::<usize>::new());
    }

    #[test]
    fn draws_every_node_once_without_overlap() {
        for direction in ["down", "right"] {
            let diagram = Diagram { direction: direction.into(), ..sample() };
            let (text, (width, height)) = svg(&diagram);
            assert!(text.contains("Send order &lt;rule&gt;"), "labels are escaped");
            assert!(text.contains(">added</text>") && text.contains(">removed</text>"));
            assert!(!text.contains("dropped"), "an edge to a missing node is left out");
            assert_eq!(text.matches("<path d=\"M").count(), 7 + 1 + 4, "seven edges, the store's lip, four arrowheads");
            assert!(width > 150.0 && height > 150.0);
            if direction == "down" {
                assert!(height > width * 0.6, "layers stack downwards");
            }
        }
        // Nodes in one layer never share space.
        let (text, _) = svg(&sample());
        let boxes: Vec<(f32, f32, f32, f32)> = text
            .lines()
            .filter(|l| l.starts_with("<rect x=") && l.contains("stroke-width=\"1.6\""))
            .map(|l| {
                let num = |key: &str| -> f32 {
                    let at = l.find(key).unwrap() + key.len();
                    l[at..].split('"').next().unwrap().parse().unwrap()
                };
                (num(" x=\""), num(" y=\""), num("width=\""), num("height=\""))
            })
            .collect();
        assert_eq!(boxes.len(), 7);
        for (i, a) in boxes.iter().enumerate() {
            for b in &boxes[i + 1..] {
                let apart = a.0 + a.2 <= b.0 || b.0 + b.2 <= a.0 || a.1 + a.3 <= b.1 || b.1 + b.3 <= a.1;
                assert!(apart, "{a:?} overlaps {b:?}");
            }
        }
    }
}
