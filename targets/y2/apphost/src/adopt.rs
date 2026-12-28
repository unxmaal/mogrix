pub fn adopt(
    _: &std::path::Path,
    _: &std::path::Path,
    _: crate::spawn::User,
    _: &mut dyn FnMut() -> std::io::Result<()>,
) -> std::io::Result<()> {
    Ok(())
}
