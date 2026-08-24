use std::process::ExitCode;

use clap::Parser;

use hamr::cli::{Cli, Command};
use hamr::ctx::Ctx;
use hamr::{linker, packages, profile, repo, status};

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(&cli) {
        Ok(code) => ExitCode::from(code),
        Err(err) => {
            eprintln!("error: {err:#}");
            ExitCode::from(1)
        }
    }
}

fn run(cli: &Cli) -> anyhow::Result<u8> {
    let ctx = Ctx::from_cli(cli)?;
    match &cli.command {
        Command::Init { remote } => repo::cmd_init(&ctx, remote.as_deref()),
        Command::Add { paths, for_tag } => linker::cmd_add(&ctx, paths, for_tag.as_deref()),
        Command::Restore { paths } => linker::cmd_restore(&ctx, paths),
        Command::Link {
            paths,
            force,
            prune,
        } => linker::cmd_link(&ctx, paths, *force, *prune),
        Command::Unlink { paths } => linker::cmd_unlink(&ctx, paths),
        Command::Status { fetch } => status::cmd_status(&ctx, *fetch),
        Command::Sync {
            no_commit,
            no_push,
            packages,
        } => repo::cmd_sync(&ctx, *no_commit, *no_push, *packages),
        Command::Install => packages::cmd_install(&ctx),
        Command::Profile { add, rm } => profile::cmd_profile(&ctx, add, rm),
    }
}
