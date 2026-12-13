//! The KryptonDB command-line entry point. Argument definitions and command logic live in focused modules.

use clap::Parser;

mod agent;
mod cli;
mod commands;
mod seed;
mod signals;
mod uri;

use cli::{Cli, Cmd};

fn main() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        // Recursive BSON and engine walks need more than Tokio's default stack.
        .thread_stack_size(16 * 1024 * 1024)
        .build()
        .expect("tokio runtime");
    runtime.block_on(real_main())
}

async fn real_main() {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Run(args) => commands::run(args).await,
        Cmd::Reset(args) => commands::reset(args).await,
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
