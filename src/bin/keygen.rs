//! License key generator -- NOT included in WASM builds and NOT part of the
//! library: it needs the `license-signing` feature and reads the **private**
//! Ed25519 key from a file or environment variable at run time. The private key
//! is never compiled into any binary.
//!
//! # Usage
//!
//! ```text
//! # one-time: create a key pair (private key file is written with mode 0600)
//! cargo run --features license-signing --bin keygen -- --generate-keypair --out release.key
//! #   prints the PUBLIC key; commit it in src/license/release_pubkey.rs before a release
//!
//! # issue keys (private key from --private-key-file or $RECTOPDF_LICENSE_PRIVATE_KEY)
//! cargo run --features license-signing --bin keygen -- --private-key-file release.key \
//!     --tier pro --licensee "Acme Corp" --expiry 2027-01-01 --domain app.acme.com --domain '*.acme.io'
//!
//! # print the public key of an existing private key file
//! cargo run --features license-signing --bin keygen -- --private-key-file release.key --print-pubkey
//! ```
//!
//! Private key file format: 64 hex characters (the 32-byte Ed25519 seed).

#[cfg(not(target_arch = "wasm32"))]
use rectopdf::license::issue::{encode_license_key_with, keypair_from_seed, seed_from_hex, to_hex};
#[cfg(not(target_arch = "wasm32"))]
use rectopdf::license::Tier;

#[cfg(not(target_arch = "wasm32"))]
fn die(msg: &str) -> ! {
    eprintln!("error: {msg}");
    std::process::exit(1);
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    let args: Vec<String> = std::env::args().collect();

    if args.iter().any(|a| a == "--generate-keypair") {
        generate_keypair(&args);
        return;
    }

    let seed = load_seed(&args);
    let kp = keypair_from_seed(seed);
    if args.iter().any(|a| a == "--print-pubkey") {
        println!("{}", to_hex(kp.pk.as_ref()));
        return;
    }

    let tier_str = flag_value(&args, "--tier")
        .unwrap_or_else(|| die("--tier <free|pro|enterprise> is required"));
    let licensee =
        flag_value(&args, "--licensee").unwrap_or_else(|| die("--licensee <name> is required"));
    let tier = match tier_str.to_lowercase().as_str() {
        "free" => Tier::Free,
        "pro" => Tier::Pro,
        "enterprise" => Tier::Enterprise,
        other => die(&format!(
            "unknown tier '{other}'; use free, pro, or enterprise"
        )),
    };
    let expiry_ts: u64 = match flag_value(&args, "--expiry") {
        None => 0, // perpetual
        Some(s) => parse_date(&s).unwrap_or_else(|e| die(&e)),
    };
    // --domain may repeat; --domains takes a comma-separated list.
    let mut domains: Vec<String> = args
        .windows(2)
        .filter(|w| w[0] == "--domain")
        .map(|w| w[1].clone())
        .collect();
    if let Some(list) = flag_value(&args, "--domains") {
        domains.extend(list.split(',').map(|d| d.trim().to_string()));
    }
    let refs: Vec<&str> = domains.iter().map(String::as_str).collect();

    match encode_license_key_with(&kp, tier, expiry_ts, &licensee, &refs) {
        Ok(key) => println!("{key}"),
        Err(e) => die(&e.to_string()),
    }
}

/// Read the private key (hex seed) from `--private-key-file` or the
/// `RECTOPDF_LICENSE_PRIVATE_KEY` environment variable.
#[cfg(not(target_arch = "wasm32"))]
fn load_seed(args: &[String]) -> [u8; 32] {
    let text = match flag_value(args, "--private-key-file") {
        Some(path) => std::fs::read_to_string(&path)
            .unwrap_or_else(|e| die(&format!("cannot read private key file '{path}': {e}"))),
        None => std::env::var("RECTOPDF_LICENSE_PRIVATE_KEY").unwrap_or_else(|_| {
            die("private key required: pass --private-key-file <path> or set RECTOPDF_LICENSE_PRIVATE_KEY")
        }),
    };
    seed_from_hex(&text).unwrap_or_else(|e| die(&e.to_string()))
}

/// `--generate-keypair --out <file>`: write a fresh private key (mode 0600,
/// refuses to overwrite) and print the public key.
#[cfg(not(target_arch = "wasm32"))]
fn generate_keypair(args: &[String]) {
    use std::io::Write;
    let out = flag_value(args, "--out")
        .unwrap_or_else(|| die("--generate-keypair needs --out <private-key-file>"));
    let mut seed = [0u8; 32];
    if getrandom::getrandom(&mut seed).is_err() {
        die("cannot read OS randomness");
    }
    let kp = keypair_from_seed(seed);
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts
        .open(&out)
        .unwrap_or_else(|e| die(&format!("cannot create '{out}' (must not exist): {e}")));
    if writeln!(f, "{}", to_hex(&seed)).is_err() {
        die("cannot write private key file");
    }
    eprintln!("private key written to {out} (keep it secret, never commit it)");
    println!("{}", to_hex(kp.pk.as_ref()));
}

/// Parse `YYYY-MM-DD` into a Unix timestamp (midnight UTC).
#[cfg(not(target_arch = "wasm32"))]
fn parse_date(s: &str) -> Result<u64, String> {
    let parts: Vec<&str> = s.split('-').collect();
    if parts.len() != 3 {
        return Err(format!("--expiry must be YYYY-MM-DD, got '{}'", s));
    }
    let year: i64 = parts[0]
        .parse()
        .map_err(|_| format!("invalid year in '{}'", s))?;
    let month: u64 = parts[1]
        .parse()
        .map_err(|_| format!("invalid month in '{}'", s))?;
    let day: u64 = parts[2]
        .parse()
        .map_err(|_| format!("invalid day in '{}'", s))?;

    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return Err(format!("date out of range: '{}'", s));
    }

    // Days since Unix epoch using the proleptic Gregorian calendar (good
    // enough for license expiry precision — off by at most 1 day for dates
    // near leap years, which is acceptable here).
    let days = days_since_epoch(year, month, day)?;
    Ok(days * 86_400)
}

#[cfg(not(target_arch = "wasm32"))]
fn days_since_epoch(year: i64, month: u64, day: u64) -> Result<u64, String> {
    // Zeller / civil day count: days from 1970-01-01.
    let m = month as i64;
    let d = day as i64;
    let y = if m <= 2 { year - 1 } else { year };
    let m_adj = if m <= 2 { m + 9 } else { m - 3 };

    let jdn = (365 * y) + (y / 4) - (y / 100) + (y / 400) + ((153 * m_adj + 2) / 5) + d + 1_721_119;

    // Julian Day Number of 1970-01-01 is 2_440_588.
    let epoch_jdn: i64 = 2_440_588;
    let delta = jdn - epoch_jdn;
    if delta < 0 {
        return Err(format!("expiry date {} is before 1970-01-01", year));
    }
    Ok(delta as u64)
}

#[cfg(not(target_arch = "wasm32"))]
fn flag_value(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

#[cfg(target_arch = "wasm32")]
fn main() {}
