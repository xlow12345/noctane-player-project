//! Build script for Noctane Supabase configuration.
//!
//! Reads NOCTANE_SUPABASE_URL and NOCTANE_SUPABASE_ANON_KEY from the build
//! environment and emits them as cargo:rustc-env so they are available via
//! option_env!() in the Rust source at compile time.
//!
//! In development, runtime environment variables take precedence.
//! In packaged production builds, these compile-time values are the only
//! source of Supabase configuration — end users are never asked to enter
//! their own Supabase credentials.
//!
//! The anon key is a public/publishable key and is safe to embed.
//! A service-role key must NEVER be included here.

#[allow(unexpected_cfgs)]
fn main() {
    tauri_build::build();

    let supabase_url = std::env::var("NOCTANE_SUPABASE_URL");
    let supabase_anon_key = std::env::var("NOCTANE_SUPABASE_ANON_KEY");

    // Emit values as cargo:rustc-env so option_env!() picks them up in source.
    if let Ok(ref url) = supabase_url {
        println!("cargo:rustc-env=NOCTANE_SUPABASE_URL={url}");
    }
    if let Ok(ref key) = supabase_anon_key {
        println!("cargo:rustc-env=NOCTANE_SUPABASE_ANON_KEY={key}");
    }

    // In release builds, warn if Supabase is not configured so packagers
    // know authentication will not be available. Do not print credential
    // values — only whether they are present or absent.
    if cfg!(release) {
        match (&supabase_url, &supabase_anon_key) {
            (Ok(_), Ok(_)) => {
                eprintln!("[build] Supabase URL and anon key configured at build time.");
            }
            (Ok(_), Err(_)) => {
                eprintln!("[build] WARNING: NOCTANE_SUPABASE_URL set but NOCTANE_SUPABASE_ANON_KEY missing. Supabase auth will not work.");
            }
            (Err(_), Ok(_)) => {
                eprintln!("[build] WARNING: NOCTANE_SUPABASE_ANON_KEY set but NOCTANE_SUPABASE_URL missing. Supabase auth will not work.");
            }
            (Err(_), Err(_)) => {
                eprintln!("[build] WARNING: NOCTANE_SUPABASE_URL and NOCTANE_SUPABASE_ANON_KEY not set at build time. Supabase authentication will be unavailable. Set them before `cargo build --release` or configure them at runtime via environment variables.");
            }
        }
    }
}
