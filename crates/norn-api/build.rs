use std::io::{self, Write};

fn main() -> io::Result<()> {
    writeln!(
        io::stdout().lock(),
        "cargo::rustc-check-cfg=cfg(kernel_trace)"
    )
}
