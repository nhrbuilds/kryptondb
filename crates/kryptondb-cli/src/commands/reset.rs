//! Remove a store's data.

use std::path::{Path, PathBuf};

use crate::cli::ResetArgs;

/// The store a reset acts on: the one named with `--data-dir`, resolved to
/// an absolute path. A server without `--data-dir` keeps nothing on disk,
/// so there is nothing to remove.
pub(super) fn reset(args: ResetArgs) {
    let Some(path) = args.data_dir else {
        println!(
            "kryptondb: the server is in memory by default, so there is no store to remove; \
             name the store of a server started with --data-dir, e.g. --data-dir {}",
            crate::cli::DEFAULT_STORE_DIR
        );
        return;
    };
    let store = absolute(&path);
    if !store.exists() {
        println!(
            "kryptondb: no store at {} (nothing to remove)",
            store.display()
        );
        return;
    }
    let lock_path = store.join(kryptondb_storage::version::LOCK_FILE);
    let lock = match std::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
    {
        Ok(lock) => lock,
        Err(e) => {
            eprintln!(
                "kryptondb: cannot check the store at {}: {}",
                store.display(),
                e
            );
            std::process::exit(2);
        }
    };
    if lock.try_lock().is_err() {
        let pid = std::fs::read_to_string(&lock_path).unwrap_or_default();
        let pid = pid.trim();
        eprintln!(
            "kryptondb: the store at {} is in use{}; stop that server (Ctrl-C, or SIGTERM) and \
             run `kryptondb reset --data-dir` on it again",
            store.display(),
            if pid.is_empty() {
                String::new()
            } else {
                format!(" by kryptondb pid {pid}")
            }
        );
        std::process::exit(2);
    }
    // Unix removes a file another handle has open; Windows does not, so the
    // lock is released there before the directory goes.
    #[cfg(not(unix))]
    drop(lock);
    match std::fs::remove_dir_all(&store) {
        Ok(()) => println!("kryptondb: removed the store at {}", store.display()),
        Err(e) => {
            eprintln!(
                "kryptondb: cannot remove the store at {}: {}",
                store.display(),
                e
            );
            std::process::exit(2);
        }
    }
}

fn absolute(path: &Path) -> PathBuf {
    match std::path::absolute(path) {
        Ok(path) => path,
        Err(_) => path.to_path_buf(),
    }
}
