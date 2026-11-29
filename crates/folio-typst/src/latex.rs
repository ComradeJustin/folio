//! LaTeX math, as Markdown notes everywhere write it, into Typst math.

/// Convert the inside of `$...$`, written as LaTeX, to Typst math.
pub fn to_typst(latex: &str) -> Result<String, String> {
    let latex = latex.trim();
    if latex.is_empty() {
        return Ok(String::new());
    }
    // The converter is not ours and takes arbitrary input; a formula it
    // cannot cope with must not take the renderer down with it.
    let converted = std::panic::catch_unwind(|| tylax::latex_to_typst(latex))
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
