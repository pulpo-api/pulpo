#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // `Pulpo mcp [-w DIR]`: the app itself is the MCP server for the user's AI, so no
    // separate command line is needed. Handled before the window (and its
    // single-instance check) starts.
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("mcp") {
        std::process::exit(pulpo_desktop_lib::serve_mcp(&args[1..]));
    }
    pulpo_desktop_lib::run()
}
