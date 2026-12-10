// Renders design/logo.svg into transparent PNGs and (optionally) a multi-size
// .ico used by the tray, the panel header and the executable resource.
// Build-time tool only; nothing from here ships in the application.
//
// cargo run --release --manifest-path tools/logo-render/Cargo.toml -- \
//     design/logo.svg <out-dir> [assets/icon.ico]

use std::path::Path;

const SIZES: [u32; 8] = [16, 24, 32, 48, 64, 128, 256, 512];

fn main() {
    let mut args = std::env::args().skip(1);
    let input = args.next().expect("usage: logo-render <svg> <out-dir> [ico]");
    let output = args.next().expect("usage: logo-render <svg> <out-dir> [ico]");
    let ico_path = args.next();

    let data = std::fs::read(&input).expect("read svg");
    let tree = resvg::usvg::Tree::from_data(
        &data,
        &resvg::usvg::Options::default(),
        &resvg::usvg::Resolvers::default(),
    )
    .expect("parse svg");
    let size = tree.size();

    std::fs::create_dir_all(&output).expect("create output directory");
    let mut ico_entries: Vec<(u32, Vec<u8>)> = Vec::new();

    for pixels in SIZES {
        let mut pixmap = resvg::tiny_skia::Pixmap::new(pixels, pixels).expect("pixmap");
        let transform = resvg::tiny_skia::Transform::from_scale(
            pixels as f32 / size.width(),
            pixels as f32 / size.height(),
        );
        resvg::render(&tree, transform, &mut pixmap.as_mut());
        let path = Path::new(&output).join(format!("logo-{pixels}.png"));
        pixmap.save_png(&path).expect("write png");
        println!("{}", path.display());

        if pixels <= 256 {
            ico_entries.push((pixels, std::fs::read(&path).expect("read png")));
        }
    }

    if let Some(path) = ico_path {
        write_ico(&path, &ico_entries).expect("write ico");
        println!("{path}");
    }
}

fn write_ico(path: &str, entries: &[(u32, Vec<u8>)]) -> std::io::Result<()> {
    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());

    let mut offset = 6 + 16 * entries.len();
    for (size, bytes) in entries {
        let dimension = if *size >= 256 { 0 } else { *size as u8 };
        out.push(dimension);
        out.push(dimension);
        out.push(0);
        out.push(0);
        out.extend_from_slice(&1u16.to_le_bytes()); // colour planes
        out.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
        out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(&(offset as u32).to_le_bytes());
        offset += bytes.len();
    }
    for (_, bytes) in entries {
        out.extend_from_slice(bytes);
    }
    std::fs::write(path, out)
}
