//! Turn E1M1's vertices (`e1m1.rs`, copied out of the shareware `doom1.wad`)
//! into `vertices.rs`: two `f32` arrays, padded to a whole number of chunks
//! with points behind every viewpoint.

use std::{env, fs, path::Path};

/// Vertices per chunk; must match `CHUNK` in `src/main.rs`.
const CHUNK: usize = 16;
/// Viewpoints the frames cycle through.
const VIEWS_COUNT: u16 = 64;
include!("e1m1.rs");

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=e1m1.rs");
    let (mut xs, mut ys): (Vec<i16>, Vec<i16>) = E1M1.into_iter().unzip();
    let real = xs.len();
    // Padding: the first vertex again, which keeps the work the same.
    while xs.len() % CHUNK != 0 {
        xs.push(xs[0]);
        ys.push(ys[0]);
    }
    let list = |values: &[i16]| {
        values
            .iter()
            .map(|value| format!("{value}.0"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    // The viewpoints: a step off every seventh vertex, each looking a
    // different way around the circle (no `sin` or `cos` in `core`).
    let views = (0..VIEWS_COUNT)
        .map(|index| {
            let at = usize::from(index) * 7 % real;
            let angle = std::f64::consts::TAU * f64::from(index) / f64::from(VIEWS_COUNT);
            format!(
                "View {{ x: {:.1}, y: {:.1}, cos: {:.6}, sin: {:.6} }}",
                f64::from(xs[at]) + 16.0,
                f64::from(ys[at]) + 16.0,
                angle.cos(),
                angle.sin(),
            )
        })
        .collect::<Vec<_>>()
        .join(",\n    ");
    let source = format!(
        "// E1M1's {real} vertices, padded to whole chunks.\n\
         /// Vertex x coordinates, padded to whole chunks.\n\
         pub static XS: [f32; {padded}] = [{xs}];\n\
         /// Vertex y coordinates, padded to whole chunks.\n\
         pub static YS: [f32; {padded}] = [{ys}];\n\
         /// Where the frames look from.\n\
         pub static VIEWS: [View; {VIEWS_COUNT}] = [\n    {views}\n];\n",
        padded = xs.len(),
        xs = list(&xs),
        ys = list(&ys),
    );
    let out = Path::new(&env::var("OUT_DIR").expect("OUT_DIR")).join("vertices.rs");
    fs::write(out, source).expect("write vertices.rs");
}
