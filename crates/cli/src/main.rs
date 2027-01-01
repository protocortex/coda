// SPDX-License-Identifier: Apache-2.0

use std::io::{stderr, stdin, stdout};
use std::process::ExitCode;
use std::time::Duration;

use coda_cli::exit::FAILURE;
use coda_cli::{Context, Io, run};

/// How long background work may hold up the exit. Without a limit, a thread
/// stuck reading a closed terminal would keep the process alive.
const EXIT_GRACE: Duration = Duration::from_secs(5);

fn main() -> ExitCode {
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(e) => {
            eprintln!("coda: could not start the async runtime: {e}");
            return ExitCode::from(FAILURE);
        }
    };
    let ctx = match Context::from_env() {
        Ok(ctx) => ctx,
        Err(e) => {
            eprintln!("coda: {e}");
            return ExitCode::from(FAILURE);
        }
    };
    // Unlocked: the daemon logs to stdout from worker threads, which a lock held
    // here for the whole run would block forever.
    let (mut out, mut err) = (stdout(), stderr());
    let mut input = stdin().lock();
    let mut io = Io {
        out: &mut out,
        err: &mut err,
        input: &mut input,
    };
    let code = runtime.block_on(run(std::env::args_os(), &ctx, &mut io));
    runtime.shutdown_timeout(EXIT_GRACE);
    code
}
