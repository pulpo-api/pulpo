//! The owner's licence tool (B12.1); it is not part of the app or the CLI.
//!
//! ```text
//! cargo run -p pulpo-core --example license -- keygen <seed file>
//! cargo run -p pulpo-core --example license -- issue <seed file> --company "Acme" --seats 10 [--days 365 | --expires 2027-12-31] [--support] [--id L-0001]
//! cargo run -p pulpo-core --example license -- check <key>
//! ```
//!
//! The seed file is the private licence key: keep it out of every repository. Its public
//! half goes in `PUBLIC_KEY` (src/license.rs); a new seed makes every key issued before
//! invalid.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use pulpo_core::license::{self, Terms};
use rand_core::{OsRng, RngCore};
use std::path::Path;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("keygen") => keygen(args.get(1)),
        Some("issue") => issue(&args[1..]),
        Some("check") => check(args.get(1)),
        _ => Err("usage: license keygen <seed file> | issue <seed file> --company NAME --seats N [--days N | --expires YYYY-MM-DD] [--support] [--id ID] | check <key>".into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn keygen(file: Option<&String>) -> Result<(), String> {
    let file = Path::new(file.ok_or("keygen needs the seed file to write")?);
    if file.exists() {
        return Err(format!(
            "{} already exists: a new seed would break every key issued with it",
            file.display()
        ));
    }
    let mut seed = [0u8; 32];
    OsRng.fill_bytes(&mut seed);
    std::fs::write(file, URL_SAFE_NO_PAD.encode(seed) + "\n").map_err(|e| e.to_string())?;
    let (_, public) = license::keypair(&seed)?;
    println!("Seed written to {}", file.display());
    println!("PUBLIC_KEY = \"{}\"", URL_SAFE_NO_PAD.encode(public));
    Ok(())
}

fn read_seed(file: Option<&String>) -> Result<Vec<u8>, String> {
    let file = file.ok_or("issue needs the seed file")?;
    let text = std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?;
    URL_SAFE_NO_PAD
        .decode(text.trim())
        .map_err(|_| format!("{file} is not a licence seed"))
}

fn issue(args: &[String]) -> Result<(), String> {
    let seed = read_seed(args.first())?;
    let (signer, _) = license::keypair(&seed)?;
    let value = |flag: &str| {
        args.iter()
            .position(|a| a == flag)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let company = value("--company").ok_or("--company is missing")?;
    let seats: u32 = value("--seats")
        .ok_or("--seats is missing")?
        .parse()
        .map_err(|_| "--seats must be a number")?;
    let expires = match (value("--expires"), value("--days")) {
        (Some(date), _) => date,
        (None, Some(days)) => {
            license::in_days(days.parse::<i64>().map_err(|_| "--days must be a number")? - 1)
        }
        (None, None) => license::in_days(364),
    };
    let id = value("--id")
        .unwrap_or_else(|| format!("L-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]));
    let terms = Terms {
        id,
        company,
        seats,
        issued: license::today(),
        expires,
        priority_support: args.iter().any(|a| a == "--support"),
    };
    println!("{}", license::issue(&terms, &signer));
    eprintln!(
        "{}",
        serde_json::to_string_pretty(&terms).unwrap_or_default()
    );
    Ok(())
}

fn check(key: Option<&String>) -> Result<(), String> {
    let license = license::check(key.ok_or("check needs the key")?, &license::today())?;
    println!(
        "{}",
        serde_json::to_string_pretty(&license).unwrap_or_default()
    );
    Ok(())
}
