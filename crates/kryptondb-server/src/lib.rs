#![allow(
    clippy::too_many_arguments,
    clippy::len_without_is_empty,
    clippy::new_without_default,
    clippy::len_zero,
    clippy::needless_borrow,
    clippy::collapsible_if,
    clippy::needless_return,
    clippy::unnecessary_cast,
    clippy::collapsible_match
)]
//! Tokio async network server and command router for `kryptondb`.
//!
//! [`Server::bind`] binds TCP and/or a socket synchronously and returns an
//! error the caller can exit on; [`Server::serve`] then accepts until the
//! supplied shutdown future resolves. That split is what lets the CLI print a
//! truthful readiness line and exit non-zero on a busy port.
//!
//! ```rust,no_run
//! use std::sync::Arc;
//! use kryptondb_core::Engine;
//! # #[tokio::main] async fn main() {
//! let engine = Arc::new(Engine::new());
//! let addr: std::net::SocketAddr = "127.0.0.1:27017".parse().unwrap();
//! let server = kryptondb_server::Server::bind(
//!     engine,
//!     Some(addr),
//!     None,
//!     kryptondb_server::ServerOptions::default(),
//! )
//! .expect("bind");
//! println!("ready on {:?}", server.tcp_addr());
//! server.serve(std::future::pending()).await;
//! # }
//! ```
//!
//! # Security
//!
//! No auth, bind loopback or behind a proxy. UDS file is `0600`.

pub mod branch_caps;
pub mod commands;
pub mod connection;
pub mod idl;
pub mod idl_fields;
pub mod logging;
pub mod router;
pub mod server_info;
pub mod stage_memory;

mod cursors;
mod rng;
pub mod session;

mod server;

pub use connection::default_socket_path;
pub use router::Router;
pub use server::{
    run_server, run_server_with_limits, serve, serve_with_limits, Server, ServerOptions,
    StartupError,
};
