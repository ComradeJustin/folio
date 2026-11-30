//! LaTeX math, as Markdown notes everywhere write it, into Typst math.

use tylax::L2TOptions;

/// Convert the inside of `$...$`, written as LaTeX, to Typst math.
pub fn to_typst(latex: &str) -> Result<String, String> {
    let latex = latex.trim();
    if latex.is_empty() {
        return Ok(String::new());
    }
    // A fraction is always written out as one (`frac(a, b)`). The converter
    // would write a short one with a stroke (`a/b`), and that is only the
    // fraction it was while nothing stands beside it: what follows runs on
    // into the denominator (`\frac{g}{L}\sin` became `g/Lsin`, a name Typst
    // has never heard of), and a power or a bracket after it is the
    // denominator's and not the fraction's.
    let options = L2TOptions {
        frac_to_slash: false,
        ..L2TOptions::default()
    };
    // The converter is not ours and takes arbitrary input; a formula it
    // cannot cope with must not take the renderer down with it.
    let converted =
        std::panic::catch_unwind(|| tylax::latex_to_typst_with_options(latex, &options))
            .map_err(|_| "this LaTeX could not be converted".to_owned())?;
    // Environments that are displays in their own right (`align`,
    // `equation`) come back already wrapped as one; the wrapping is ours to
    // do.
    let converted = converted.trim();
    let unwrapped = converted
        .strip_prefix('$')
        .and_then(|rest| rest.strip_suffix('$'));
    Ok(unwrapped.unwrap_or(converted).trim().to_owned())
}
