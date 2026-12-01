//! CLI command implementations. Each command module handles one user operation.

mod bench;
mod branch;
mod database;
mod inspect;
mod run;

use crate::cli::{BenchArgs, BranchArgs, DropArgs, ForkArgs, LsArgs, RunArgs, UrlArgs};

async fn client_from_uri(uri: &str, what: &str) -> mongodb::Client {
    match mongodb::options::ClientOptions::parse(uri).await {
        Ok(options) => match mongodb::Client::with_options(options) {
            Ok(client) => client,
            Err(error) => {
                eprintln!("{} failed: client init: {}", what, error);
                std::process::exit(1);
            }
        },
        Err(error) => {
            eprintln!("{} failed: bad uri {}: {}", what, uri, error);
            std::process::exit(2);
        }
    }
}

pub(super) async fn fork(args: ForkArgs) {
    database::fork(args).await
}

pub(super) async fn drop_database(args: DropArgs) {
    database::drop_database(args).await
}

pub(super) async fn branch(args: BranchArgs) {
    branch::create(args).await
}

pub(super) async fn list_databases(args: LsArgs) {
    inspect::list_databases(args).await
}

pub(super) async fn print_url(args: UrlArgs) {
    inspect::print_url(args).await
}

pub(super) async fn benchmark(args: BenchArgs) {
    bench::run(args).await
}

pub(super) async fn run(args: RunArgs) {
    run::run(args).await
}
