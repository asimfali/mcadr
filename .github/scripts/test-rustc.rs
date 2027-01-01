use std::{
    env, io,
    process::{self, Command},
};

fn main() -> io::Result<()> {
    let mut args = env::args_os().skip(1);
    let mut compiler = Command::new(args.next().expect("compiler path"));
    let args: Vec<_> = args.collect();
    compiler.args(&args);

    // Cargo applies the package profile to the library and its test targets.
    // Override its opt-level only for the test harness and integration tests of the
    // kernel crates; the libraries themselves stay optimised for the test run.
    if matches!(
        env::var("CARGO_PKG_NAME").as_deref(),
        Ok("mcadr-math" | "mcadr-brep" | "mcadr-ops" | "mcadr-sketch" | "mcadr-trace")
    ) && args.iter().any(|arg| arg == "--test")
    {
        compiler.arg("-Copt-level=0");
    }

    process::exit(compiler.status()?.code().unwrap_or(1));
}
