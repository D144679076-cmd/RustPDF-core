//! Perf/parity probe: time each page render and print a content hash.
//! Usage: perf_render <pdf> [scale]
use std::time::Instant;
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let bytes = std::fs::read(&a[1]).unwrap();
    let scale: f64 = a.get(2).map(|s| s.parse().unwrap()).unwrap_or(1.0);
    let doc = rectopdf::parser::objects::PdfDocument::parse(bytes).unwrap();
    for i in 0..17 {
        let t = Instant::now();
        let r = rectopdf::render::render_page_rgba(&doc, i, scale);
        let ms = t.elapsed().as_secs_f64() * 1e3;
        let Ok((w, h, d)) = r else { break };
        let mut hs: u64 = 1469598103934665603;
        for b in &d {
            hs = (hs ^ *b as u64).wrapping_mul(1099511628211);
        }
        if let Ok(dir) = std::env::var("DUMP_DIR") {
            if i == 0 {
                std::fs::write(format!("{dir}/p0.raw"), &d).unwrap();
            }
        }
        println!("p{i} {w}x{h} {ms:.0}ms hash={hs:016x}");
    }
}
