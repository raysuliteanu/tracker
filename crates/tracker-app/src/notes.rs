//! Writing notes in the user's editor, as `tracker add -e` and the TUI do.
//! The caller must not hold the store's write lock meanwhile.

use std::io::Write as _;

use anyhow::Context as _;

pub fn edit_in_editor(initial: &str) -> anyhow::Result<String> {
    let editor = std::env::var_os("EDITOR").context("EDITOR must be set when editing notes")?;
    let mut file = tempfile::NamedTempFile::new().context("create temporary notes file")?;
    file.write_all(initial.as_bytes())?;
    let status = std::process::Command::new(editor)
        .arg(file.path())
        .status()
        .context("launch EDITOR")?;
    if !status.success() {
        anyhow::bail!("EDITOR exited with {status}");
    }
    std::fs::read_to_string(file.path()).context("read edited notes")
}
