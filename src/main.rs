mod desktop;
mod renderer;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let [flag, token] = args.as_slice()
        && flag == "--content-process"
    {
        renderer::run_content_process(token.clone());
        return;
    }
    if args == ["--version"] {
        println!(
            "Volteia {} (Servo checkout {})",
            env!("CARGO_PKG_VERSION"),
            env!("VOLTEIA_SERVO_REVISION")
        );
    } else if args == ["--mcp"] {
        if let Err(error) = volteia::mcp::run() {
            eprintln!("Volteia MCP: {error}");
            std::process::exit(1);
        }
    } else if args == ["--help"] || args == ["-h"] {
        println!(
            "Volteia Browser\n\n  volteia-browser [ADDRESS]  Open the Rust desktop browser\n  volteia-browser --mcp      Control the running profile over MCP stdio\n\nVOLTEIA_PROFILE_DIR selects an isolated browser profile."
        );
    } else if args.len() <= 1 && !args.first().is_some_and(|arg| arg.starts_with('-')) {
        if rustls::crypto::aws_lc_rs::default_provider()
            .install_default()
            .is_err()
        {
            eprintln!("Volteia: Cannot initialize TLS provider.");
            std::process::exit(1);
        }
        if let Err(error) = desktop::run(args.first().cloned()) {
            eprintln!("Volteia: {error}");
            std::process::exit(1);
        }
    } else {
        eprintln!("Unknown option. Use --help for usage.");
        std::process::exit(2);
    }
}
