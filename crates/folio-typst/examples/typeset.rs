//! Typeset something and write it to a PNG, to look at what comes out.
//!
//! ```sh
//! cargo run -p folio-typst --example typeset -- out.png latex '\frac{a}{b}'
//! cargo run -p folio-typst --example typeset -- out.png typst 'sum_(i=1)^n i'
//! cargo run -p folio-typst --example typeset -- out.png markup '*Hello*'
//! ```
//!
//! Several formulas may be given; they are stacked, each on a line showing
//! its baseline.

use std::{fs::File, io::BufWriter};

use folio_typst::{Engine, Look, MathSyntax, Piece, latex};

const PAPER: [u8; 3] = [24, 25, 28];
const INK: [u8; 3] = [212, 212, 206];

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [out, kind, sources @ ..] = args.as_slice() else {
        eprintln!("usage: typeset OUT.png latex|typst|display|markup SOURCE...");
        std::process::exit(2);
    };
    let engine = Engine::new(None);
    let look = Look::new(INK, 11.0, 2.0);

    let mut pictures = Vec::new();
    for source in sources {
        let piece = match kind.as_str() {
            "markup" => Piece::Markup {
                source: source.clone(),
                width_pt: 300,
                folder: String::new(),
            },
            "typst" => Piece::Math {
                source: source.clone(),
                syntax: MathSyntax::Typst,
                display: false,
            },
            "display" => Piece::Math {
                source: source.clone(),
                syntax: MathSyntax::Latex,
                display: true,
            },
            _ => Piece::Math {
                source: source.clone(),
                syntax: MathSyntax::Latex,
                display: false,
            },
        };
        if matches!(kind.as_str(), "latex" | "display") {
            println!(
                "{source}\n    -> {}",
                latex::to_typst(source).unwrap_or_else(|e| format!("error: {e}"))
            );
        }
        match engine.picture(&piece, &look) {
            Ok(picture) => pictures.push(picture),
            Err(why) => println!("{source}\n    could not be typeset: {why}"),
        }
    }

    // Stack them on the note's background, with a faint rule at each
    // baseline.
    let gap = 12;
    let width = pictures.iter().map(|p| p.width).max().unwrap_or(1) + 2 * gap;
    let height = pictures.iter().map(|p| p.height + gap).sum::<u32>() + gap;
    let mut canvas: Vec<u8> = PAPER
        .iter()
        .copied()
        .cycle()
        .take((width * height * 3) as usize)
        .collect();
    let mut top = gap;
    for picture in &pictures {
        if let Some(baseline) = picture.baseline {
            let y = top + baseline.round() as u32;
            for x in 0..width {
                let at = ((y.min(height - 1) * width + x) * 3) as usize;
                canvas[at..at + 3].copy_from_slice(&[70, 74, 90]);
            }
        }
        for row in 0..picture.height {
            for column in 0..picture.width {
                let from = ((row * picture.width + column) * 4) as usize;
                let to = (((top + row) * width + gap + column) * 3) as usize;
                let alpha = picture.rgba[from + 3] as u32;
                for channel in 0..3 {
                    let over = picture.rgba[from + channel] as u32;
                    let under = canvas[to + channel] as u32;
                    canvas[to + channel] = ((over * alpha + under * (255 - alpha)) / 255) as u8;
                }
            }
        }
        top += picture.height + gap;
    }

    let mut encoder = png::Encoder::new(
        BufWriter::new(File::create(out).expect("create output")),
        width,
        height,
    );
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .and_then(|mut writer| writer.write_image_data(&canvas))
        .expect("write PNG");
    println!("wrote {out}");
}
