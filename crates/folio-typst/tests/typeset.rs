//! Tests for the embedded Typst compiler. Each test compiles real input and
//! checks the output pixels.

use std::sync::OnceLock;
use std::time::Duration;

use folio_typst::{Engine, Look, MathSyntax, Outcome, Picture, Piece, Renderer, latex};

const INK: [u8; 3] = [212, 212, 206];

fn look() -> Look {
    Look::new(INK, 11.0, 2.0)
}

/// Returns one engine for all tests, because each new engine reads the
/// installed fonts.
fn engine() -> &'static Engine {
    static ENGINE: OnceLock<Engine> = OnceLock::new();
    ENGINE.get_or_init(|| Engine::new(None))
}

fn math(source: &str, syntax: MathSyntax, display: bool) -> Result<Picture, String> {
    engine().picture(
        &Piece::Math {
            source: source.to_owned(),
            syntax,
            display,
        },
        &look(),
    )
}

fn inked(picture: &Picture) -> usize {
    picture
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|pixel| pixel[3] > 0)
        .count()
}

#[test]
fn math_in_a_line_comes_with_its_baseline() {
    let x = math("x", MathSyntax::Latex, false).unwrap();
    assert!(inked(&x) > 20, "something was drawn");
    assert_eq!(x.rgba.len(), (x.width * x.height * 4) as usize);

    let solid = x
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .max_by_key(|pixel| pixel[3])
        .unwrap();
    assert!(solid[3] > 128, "some pixel is mostly covered");
    for (got, wanted) in solid[..3].iter().zip(INK) {
        assert!(got.abs_diff(wanted) <= 2, "ink is {:?}", &solid[..3]);
    }
    assert_eq!(x.rgba[3], 0, "the corner is clear");

    let baseline = |picture: &Picture| picture.baseline.expect("math in a line has a baseline");
    assert!(
        baseline(&x) > x.height as f32 * 0.6,
        "x: baseline {} of {}",
        baseline(&x),
        x.height
    );
    let y = math("y", MathSyntax::Latex, false).unwrap();
    assert!(
        y.height as f32 - baseline(&y) > x.height as f32 - baseline(&x) + 2.0,
        "y has a descender"
    );
    let fraction = math(r"\frac{a}{b}", MathSyntax::Latex, false).unwrap();
    assert!(fraction.height > x.height + 8, "a fraction is tall");
    let below = fraction.height as f32 - baseline(&fraction);
    assert!(
        below > 6.0 && baseline(&fraction) > 6.0,
        "and is on both sides of the baseline"
    );
}

#[test]
fn display_math_is_larger_and_has_no_baseline() {
    let inline = math(r"\sum_{i=1}^{n} i", MathSyntax::Latex, false).unwrap();
    let display = math(r"\sum_{i=1}^{n} i", MathSyntax::Latex, true).unwrap();
    assert!(display.height > inline.height, "limits go above and below");
    assert_eq!(display.baseline, None);
}

#[test]
fn math_can_be_written_as_typst() {
    let typst = math("integral_0^1 x^2 dif x = 1/3", MathSyntax::Typst, true).unwrap();
    assert!(inked(&typst) > 200);
    let latex = math(r"\int_0^1 x^2 \, dx = \frac{1}{3}", MathSyntax::Latex, true).unwrap();
    assert!((typst.width as i64 - latex.width as i64).abs() < typst.width as i64 / 4);
}

#[test]
fn math_that_cannot_be_typeset_says_why() {
    let error = math("undefinedthing(", MathSyntax::Typst, false).unwrap_err();
    assert!(!error.is_empty());
    assert!(
        math("   ", MathSyntax::Latex, false).is_err(),
        "nothing is not math"
    );
}

#[test]
fn common_latex_converts() {
    for (latex, wanted) in [
        (r"\alpha + \beta", "alpha"),
        (r"\frac{a+b}{c}", "frac"),
        (r"\sqrt{x}", "sqrt"),
        (r"\mathbb{R}", "RR"),
        (r"x \leq y", "<="),
        (
            r"\begin{pmatrix} a & b \\ c & d \end{pmatrix}",
            "a, b ; c, d",
        ),
        (
            r"\begin{cases} x & x \geq 0 \\ -x & \text{otherwise} \end{cases}",
            "cases(",
        ),
        (
            "\\begin{aligned}\na &= b \\\\\nc &= d\n\\end{aligned}",
            "\\",
        ),
        (r"\begin{align} x &= 1 \\ y &= 2 \end{align}", "x & = 1"),
    ] {
        let typst = latex::to_typst(latex).unwrap();
        assert!(
            typst.contains(wanted),
            "{latex} became {typst:?}, without {wanted:?}"
        );
        assert!(!typst.contains('$'), "{latex} became {typst:?}");
        math(latex, MathSyntax::Latex, true)
            .unwrap_or_else(|e| panic!("{latex} became {typst:?}: {e}"));
    }
}

#[test]
fn a_fraction_is_a_fraction_whatever_stands_beside_it() {
    for latex in [
        r"\frac{g}{L}\sin\theta = 0",
        r"\ddot{\theta} + \frac{g}{L}\sin\theta = 0",
        r"\frac{1}{2}\cos x",
        r"\sqrt{2}\sin x",
        r"\frac{a}{b}\frac{c}{d}",
        r"\frac{a}{b}x",
        r"\frac{a}{b}\alpha",
        r"\frac{\pi}{2}n",
        r"\tfrac{1}{2}x",
        r"x\frac{a}{b}y",
        r"e^{\frac{1}{2}x}",
    ] {
        let typst = latex::to_typst(latex).unwrap();
        for display in [false, true] {
            let picture = math(latex, MathSyntax::Latex, display)
                .unwrap_or_else(|e| panic!("{latex} became {typst:?}: {e}"));
            assert!(inked(&picture) > 50, "{latex} became {typst:?}");
        }
    }

    let same = |latex: &str, typst: &str| {
        let from_latex = math(latex, MathSyntax::Latex, true).unwrap();
        let written = math(typst, MathSyntax::Typst, true).unwrap();
        (from_latex.width, from_latex.height) == (written.width, written.height)
            && from_latex == written
    };
    for (latex, meant, mistaken) in [
        (r"\frac{a}{b}x", "frac(a, b) x", "a/(b x)"),
        (r"\frac{a}{b}^2", "frac(a, b)^2", "a/(b^2)"),
        (r"\frac{a}{b}(x+1)", "frac(a, b) (x + 1)", "a/(b(x + 1))"),
        (
            r"\frac{a}{b}\frac{c}{d}",
            "frac(a, b) frac(c, d)",
            "a/(b c)/d",
        ),
        (
            r"\frac{g}{L}\sin\theta",
            "frac(g, L) sin theta",
            "g/(L sin theta)",
        ),
    ] {
        let became = latex::to_typst(latex).unwrap();
        assert!(same(latex, meant), "{latex} became {became:?}");
        assert!(!same(latex, mistaken), "{latex} became {became:?}");
    }
}

#[test]
fn markup_is_set_to_the_width_given() {
    let piece = |width_pt| Piece::Markup {
        source: "A *bold* claim and a table:\n#table(columns: 2, [a], [b], [c], [d])".to_owned(),
        width_pt,
        folder: String::new(),
    };
    let narrow = engine().picture(&piece(100), &look()).unwrap();
    let wide = engine().picture(&piece(300), &look()).unwrap();
    // The scale is two pixels per point.
    assert_eq!((narrow.width, wide.width), (200, 600));
    assert!(narrow.height > wide.height, "narrower means more lines");
}

#[test]
fn a_document_is_compiled_again_as_it_changes() {
    let mut document = engine().document("notes/paper.typ").unwrap();
    assert!(document.page_sizes().is_empty());

    let problems = document.update("= Title\n\nSome text.\n".to_owned());
    assert!(problems.is_empty(), "{problems:?}");
    let sizes = document.page_sizes();
    assert_eq!(sizes.len(), 1);
    assert!((sizes[0].0 - 595.28).abs() < 0.1, "an A4 page, {sizes:?}");
    let first = document.page_stamp(0).unwrap();
    let page = document.page(0, 1.0).unwrap();
    assert_eq!((page.width, page.height), (595, 842));
    assert_eq!(&page.rgba[..4], &[255, 255, 255, 255], "on white paper");

    let problems = document.update("= Title\n\nSome #nothing text.\n".to_owned());
    assert_eq!(problems.len(), 1);
    assert_eq!(problems[0].at, Some((2, 6)));
    assert!(
        problems[0].message.contains("unknown variable"),
        "{problems:?}"
    );
    assert_eq!(document.page_stamp(0), Some(first));

    document.update("= Another title\n\nSome text.\n#pagebreak()\nMore.\n".to_owned());
    assert_ne!(document.page_stamp(0), Some(first));
    assert_eq!(document.page_sizes().len(), 2);

    let text = "= Another title\n\nSome text.\n#pagebreak()\nMore.\n";
    let top = document.locate(text.find("Another").unwrap() + 2).unwrap();
    let lower = document.locate(text.find("Some").unwrap() + 2).unwrap();
    let next = document.locate(text.find("More").unwrap() + 2).unwrap();
    assert_eq!((top.page, lower.page, next.page), (0, 0, 1));
    assert!(lower.y_pt > top.y_pt);
}

#[test]
fn what_is_on_a_page_is_traced_to_where_it_was_written() {
    let text = "= A title\n\nHello there, world.\n#pagebreak()\nThe second page.\n";
    let mut document = engine().document("notes/paper.typ").unwrap();
    assert!(document.written_at(0, 100.0, 100.0).is_none(), "no pages");
    assert!(document.update(text.to_owned()).is_empty());

    for (stretch, page) in [("A title", 0), ("Hello there", 0), ("The second", 1)] {
        let at = text.find(stretch).unwrap();
        let place = document.locate(at + 3).unwrap();
        assert_eq!(place.page, page, "{stretch}");
        let found = document.written_at(place.page, place.x_pt + 0.5, place.y_pt - 2.0);
        assert_eq!(found, Some(at), "{stretch} at {place:?}");
    }
    let at = text.find("Hello").unwrap();
    let place = document.locate(at).unwrap();
    let along: Vec<usize> = (0..300u16)
        .filter_map(|step| {
            let x_pt = place.x_pt + f32::from(step) * 0.5;
            document.written_at(0, x_pt, place.y_pt - 2.0)
        })
        .collect();
    assert!(along.is_sorted(), "{along:?}");
    for word in ["Hello", "there", "world"] {
        let starts = text.find(word).unwrap();
        let within = |byte: &usize| (starts..starts + word.len()).contains(byte);
        assert!(along.iter().any(within), "{word} in {along:?}");
    }
    let line = at..=at + "Hello there, world.".len();
    assert!(along.iter().all(|byte| line.contains(byte)), "{along:?}");

    assert_eq!(document.written_at(0, 5.0, 5.0), None);
    assert_eq!(document.written_at(0, 300.0, 700.0), None);
    assert_eq!(document.written_at(2, place.x_pt, place.y_pt), None);

    let longer = format!("A new line with a #mistake in it.\n\n{text}");
    assert!(!document.update(longer.clone()).is_empty());
    let found = document.written_at(0, place.x_pt + 0.5, place.y_pt - 2.0);
    assert_eq!(found, longer.find("Hello"));

    let renderer = Renderer::new(None, || {});
    let long = Duration::from_secs(120);
    renderer.show("paper.typ", 1, Some(at + 2), || text.to_owned());
    assert!(renderer.wait_idle(long));
    let place = renderer.preview("paper.typ").unwrap().cursor.unwrap();
    assert!(renderer.take_written().is_none(), "nothing was asked");
    renderer.find_written("paper.typ", place.page, place.x_pt + 0.5, place.y_pt - 2.0);
    assert!(renderer.wait_idle(long));
    let written = renderer.take_written().expect("found");
    assert_eq!((written.path.as_str(), written.byte), ("paper.typ", at));
    assert!(renderer.take_written().is_none(), "taken once");
    renderer.find_written("paper.typ", 0, 5.0, 5.0);
    renderer.find_written("other.typ", 0, place.x_pt, place.y_pt);
    assert!(renderer.wait_idle(long));
    assert!(renderer.take_written().is_none());
}

#[test]
fn a_document_is_written_as_a_pdf_or_says_why_not() {
    let pdf = engine()
        .pdf("notes/paper.typ", "= Title\n\nSome text.\n".to_owned())
        .unwrap();
    assert!(pdf.starts_with(b"%PDF-"), "{:?}", &pdf[..8.min(pdf.len())]);
    let why = engine()
        .pdf(
            "notes/paper.typ",
            "= Title\n\nSome #nothing text.\n".to_owned(),
        )
        .unwrap_err();
    assert!(
        why.starts_with("line 3: ") && why.contains("unknown variable"),
        "{why}"
    );

    let vault = tempfile::tempdir().unwrap();
    std::fs::create_dir(vault.path().join("work")).unwrap();
    std::fs::write(vault.path().join("work/part.typ"), "Included text.").unwrap();
    let renderer = Renderer::new(Some(vault.path()), || {});
    let (told, results) = std::sync::mpsc::channel();
    let export = |name: &str, text: &str| {
        let file = vault.path().join(format!("work/{name}.pdf"));
        let told = told.clone();
        let path = format!("work/{name}.typ");
        renderer.export(&path, text.to_owned(), file.clone(), move |written| {
            told.send(written).unwrap();
        });
        file
    };
    let wait = Duration::from_secs(120);
    let file = export("paper", "= Paper\n\n#include \"part.typ\"\n");
    assert_eq!(results.recv_timeout(wait), Ok(Ok(())));
    let written = std::fs::read(&file).unwrap();
    assert!(written.starts_with(b"%PDF-") && written.len() > 1000);

    let broken = export("broken", "Some #nothing text.");
    let why = results.recv_timeout(wait).unwrap().unwrap_err();
    assert!(why.contains("unknown variable"), "{why}");
    assert!(!broken.exists());
    let nowhere = vault.path().join("no/such/folder/paper.pdf");
    let told_of = told.clone();
    renderer.export(
        "work/paper.typ",
        "Text.".to_owned(),
        nowhere,
        move |written| {
            told_of.send(written).unwrap();
        },
    );
    let why = results.recv_timeout(wait).unwrap().unwrap_err();
    assert!(why.starts_with("cannot write "), "{why}");
}

#[test]
fn files_come_from_the_vault_and_nowhere_else() {
    let vault = tempfile::tempdir().unwrap();
    std::fs::create_dir(vault.path().join("notes")).unwrap();
    std::fs::write(vault.path().join("notes/part.typ"), "Included text.").unwrap();
    let engine = Engine::new(Some(vault.path()));

    let mut document = engine.document("notes/main.typ").unwrap();
    assert!(
        document
            .update("#include \"part.typ\"".to_owned())
            .is_empty()
    );
    assert_eq!(document.page_sizes().len(), 1);

    let problems = document.update("#include \"../../outside.typ\"".to_owned());
    assert!(
        problems.iter().any(|problem| !problem.warning),
        "{problems:?}"
    );
    let problems = document.update("#import \"@preview/surely-not-installed:9.9.9\": *".to_owned());
    assert!(problems[0].message.contains("package"), "{problems:?}");
}

#[test]
fn a_picture_in_the_vault_is_shown_at_its_own_size_or_smaller() {
    let vault = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(vault.path().join("notes/pics")).unwrap();
    let file = std::fs::File::create(vault.path().join("notes/pics/dot.png")).unwrap();
    let mut encoder = png::Encoder::new(file, 40, 20);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().unwrap();
    writer
        .write_image_data(&[200u8, 30, 30, 255].repeat(40 * 20))
        .unwrap();
    writer.finish().unwrap();

    let engine = Engine::new(Some(vault.path()));
    let image = |path: &str, widest_pt, tallest_pt| Piece::Image {
        path: path.to_owned(),
        folder: "notes".to_owned(),
        // At two pixels per point, scale 500 gives one pixel per image pixel.
        scale: 500,
        widest_pt,
        tallest_pt,
    };
    let own = engine
        .picture(&image("pics/dot.png", 400, 400), &look())
        .unwrap();
    assert_eq!((own.width, own.height, own.baseline), (40, 20, None));
    assert_eq!(&own.rgba[..4], &[200, 30, 30, 255]);

    let narrow = engine
        .picture(&image("pics/dot.png", 10, 400), &look())
        .unwrap();
    assert_eq!((narrow.width, narrow.height), (20, 10));
    let short = engine
        .picture(&image("pics/dot.png", 400, 5), &look())
        .unwrap();
    assert_eq!((short.width, short.height), (20, 10));

    assert!(
        engine
            .picture(&image("/notes/pics/dot.png", 400, 400), &look())
            .is_ok()
    );
    assert!(
        engine
            .picture(&image("missing.png", 400, 400), &look())
            .is_err()
    );
    assert!(
        engine
            .picture(&image("../../elsewhere.png", 400, 400), &look())
            .is_err()
    );
    assert!(
        engine
            .picture(&image("https://example.com/a.png", 400, 400), &look())
            .is_err()
    );
}

#[test]
fn a_piece_that_is_too_wide_is_drawn_smaller_to_fit() {
    let long = "a_1 + a_2 + a_3 + a_4 + a_5 + a_6 + a_7 + a_8 + a_9 + a_{10} + a_{11} + a_{12}";
    let formula = |display| Piece::Math {
        source: long.to_owned(),
        syntax: MathSyntax::Latex,
        display,
    };
    let within = |piece: Piece, widest_pt| Piece::Within {
        piece: Box::new(piece),
        widest_pt,
    };
    for display in [true, false] {
        let whole = engine().picture(&formula(display), &look()).unwrap();
        // At two pixels per point, the formula is wider than the 100-point
        // limit.
        assert!(whole.width > 400, "{}", whole.width);
        let fitted = engine()
            .picture(&within(formula(display), 100), &look())
            .unwrap();
        assert!(
            fitted.width <= 200 && fitted.width > 190,
            "{}",
            fitted.width
        );
        let (by_width, by_height) = (
            fitted.width as f32 / whole.width as f32,
            fitted.height as f32 / whole.height as f32,
        );
        assert!(
            (by_width - by_height).abs() < 0.05,
            "{by_width} {by_height}"
        );
        assert_eq!(fitted.baseline.is_some(), !display);
        let roomy = engine()
            .picture(&within(formula(display), 2000), &look())
            .unwrap();
        assert_eq!((roomy.width, roomy.height), (whole.width, whole.height));
    }
}

#[test]
fn the_renderer_works_in_the_background_and_remembers() {
    let (woken, wakes) = std::sync::mpsc::channel();
    let renderer = Renderer::new(None, move || {
        let _ = woken.send(());
    });
    let piece = Piece::Math {
        source: "E = mc^2".to_owned(),
        syntax: MathSyntax::Latex,
        display: false,
    };

    assert!(
        renderer.piece(&piece, &look()).is_none(),
        "not ready the first time it is asked for"
    );
    assert!(renderer.wait_idle(Duration::from_secs(120)));
    wakes
        .recv_timeout(Duration::from_secs(1))
        .expect("the frontend was woken");
    assert!(renderer.generation() > 0);
    let Some(Outcome::Picture(first)) = renderer.piece(&piece, &look()) else {
        panic!("no picture")
    };
    let Some(Outcome::Picture(again)) = renderer.piece(&piece, &look()) else {
        panic!("no picture")
    };
    assert!(std::sync::Arc::ptr_eq(&first, &again), "made once");

    let broken = Piece::Math {
        source: "#nothing".to_owned(),
        syntax: MathSyntax::Typst,
        display: false,
    };
    assert!(renderer.piece(&broken, &look()).is_none());
    assert!(renderer.wait_idle(Duration::from_secs(60)));
    assert!(matches!(
        renderer.piece(&broken, &look()),
        Some(Outcome::Failed(_))
    ));

    assert!(renderer.preview("a.typ").is_none());
    let text = "Hello.\n#pagebreak()\nGoodbye.";
    renderer.show("a.typ", 1, Some(text.find("Goodbye").unwrap() + 1), || {
        text.to_owned()
    });
    renderer.show("a.typ", 1, Some(text.find("Goodbye").unwrap() + 1), || {
        panic!("the text is not asked for twice")
    });
    assert!(renderer.wait_idle(Duration::from_secs(60)));
    let preview = renderer.preview("a.typ").expect("compiled");
    assert_eq!(
        (preview.revision, preview.pages.len(), preview.is_stale()),
        (1, 2, false)
    );
    assert_eq!(preview.cursor.map(|place| place.page), Some(1));

    assert!(renderer.page("a.typ", 0, 1.0).is_none());
    assert!(renderer.wait_idle(Duration::from_secs(60)));
    assert_eq!(
        renderer.page("a.typ", 0, 1.0).map(|page| page.width),
        Some(595)
    );

    renderer.show("a.typ", 1, Some(2), || panic!("the text has not changed"));
    assert!(renderer.wait_idle(Duration::from_secs(60)));
    assert_eq!(
        renderer
            .preview("a.typ")
            .unwrap()
            .cursor
            .map(|place| place.page),
        Some(0)
    );

    renderer.show("a.typ", 2, None, || "Hello #nothing".to_owned());
    assert!(renderer.wait_idle(Duration::from_secs(60)));
    let preview = renderer.preview("a.typ").unwrap();
    assert!(preview.is_stale());
    assert_eq!((preview.revision, preview.pages.len()), (2, 2));
}
