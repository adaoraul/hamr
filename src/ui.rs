use std::io::{IsTerminal, Write};
use std::path::Path;

use anyhow::{Result, bail};

use crate::ctx::Ctx;

/// Ask a yes/no question. `-y` answers yes without asking; a non-TTY stdin
/// without `-y` is an error rather than a hang.
pub fn confirm(ctx: &Ctx, msg: &str) -> Result<bool> {
    if ctx.assume_yes {
        return Ok(true);
    }
    if !std::io::stdin().is_terminal() {
        bail!("refusing to prompt for confirmation (stdin is not a terminal); pass -y/--yes");
    }
    print!("{msg} [y/N] ");
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    Ok(matches!(
        line.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

/// Render a path with $HOME shortened to `~` for display.
pub fn tilde(ctx: &Ctx, path: &Path) -> String {
    match path.strip_prefix(&ctx.home) {
        Ok(rel) if !rel.as_os_str().is_empty() => format!("~/{}", rel.display()),
        _ => path.display().to_string(),
    }
}
