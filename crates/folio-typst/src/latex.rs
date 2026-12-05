//! Converts LaTeX math, as Markdown notes write it, to Typst math. [`to_typst`]
//! converts the inside of `$...$`.

use tylax::L2TOptions;

/// Converts the inside of `$...$`, written as LaTeX, to Typst math.
pub fn to_typst(latex: &str) -> Result<String, String> {
    let latex = latex.trim();
    if latex.is_empty() {
        return Ok(String::new());
    }
    // Disable slash fractions: text after `a/b` joins the denominator, as
    // `\frac{g}{L}\sin` became `g/Lsin`.
    let options = L2TOptions {
        frac_to_slash: false,
        ..L2TOptions::default()
    };
    // The converter is external and accepts any input, so catch its panics to
    // keep the renderer alive.
    let converted =
        std::panic::catch_unwind(|| tylax::latex_to_typst_with_options(latex, &options))
            .map_err(|_| "cannot convert this LaTeX".to_owned())?;
    // Strip the display wrapper of environments such as `align`, because folio
    // adds the wrapper.
    let converted = converted.trim();
    let unwrapped = converted
        .strip_prefix('$')
        .and_then(|rest| rest.strip_suffix('$'));
    Ok(unwrapped.unwrap_or(converted).trim().to_owned())
}
