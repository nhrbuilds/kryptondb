//! The KryptonDB command-line entry point. Argument definitions and command logic live in focused modules.

use clap::Parser;

mod agent;
mod cli;
mod commands;
mod logging;
mod seed;
mod signals;
mod uri;
mod wire_client;

use cli::{Cli, Cmd};

fn main() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        // Recursive BSON and engine walks need more than Tokio's default stack.
        .thread_stack_size(16 * 1024 * 1024)
        .build()
        .expect("tokio runtime");
    // Run `real_main` on a worker thread (16 MiB stack) rather than the OS
    // main thread, whose default stack on Windows is only 1 MiB and overflows
    // in debug builds during durable recovery and index restoration.
    if let Err(err) = runtime.block_on(runtime.spawn(real_main())) {
        if err.is_panic() {
            std::panic::resume_unwind(err.into_panic());
        }
    }
}

async fn real_main() {
    // The arguments first: the log format is one of them, and the
    // subscriber is what every event after this point goes through.
    let cli = Cli::parse();
    logging::init(cli.log_format);

    match cli.cmd {
        Cmd::Run(args) => commands::run(args).await,
        Cmd::Reset(args) => commands::reset(args).await,
        Cmd::Fsck(args) => commands::fsck(args),
        Cmd::Fork(args) => commands::fork(args).await,
        Cmd::Drop(args) => commands::drop_database(args).await,
        Cmd::Branch(args) => commands::branch(args).await,
        Cmd::Ls(args) => commands::list_databases(args).await,
        Cmd::Url(args) => commands::print_url(args).await,
        Cmd::Bench(args) => commands::benchmark(args).await,
        Cmd::Agent(args) => match args.cmd {
            cli::AgentCmd::Setup(args) => commands::agent_setup(args).await,
            cli::AgentCmd::Exec(args) => commands::agent_exec(args).await,
            cli::AgentCmd::Doctor(args) => commands::agent_doctor(args).await,
            cli::AgentCmd::Retire(args) => commands::agent_retire(args).await,
            cli::AgentCmd::GitBranch(args) => commands::agent_git_branch(args).await,
            cli::AgentCmd::GitSync => commands::agent_git_sync().await,
            cli::AgentCmd::Hook(args) => commands::agent_hook(args).await,
            cli::AgentCmd::Uninstall(args) => commands::agent_uninstall(args).await,
        },
    }
}
