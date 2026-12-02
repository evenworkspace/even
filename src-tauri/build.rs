fn main() {
    // Telemetry keys are read at compile time via option_env!; without this,
    // cargo won't recompile when they change between builds.
    println!("cargo:rerun-if-env-changed=EVEN_POSTHOG_KEY");
    println!("cargo:rerun-if-env-changed=EVEN_POSTHOG_HOST");
    println!("cargo:rerun-if-env-changed=EVEN_SENTRY_DSN");

    // Compile the native WKWebView snapshot helper (browser_screenshot bridge).
    // Gate on the TARGET os (CARGO_CFG_TARGET_OS), not cfg!(target_os): in a
    // build script cfg! describes the HOST, which wrongly compiles the ObjC
    // helpers when cross-compiling from a Mac to Windows/Linux.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rerun-if-changed=snapshot.m");
        println!("cargo:rerun-if-changed=popup_close.m");
        println!("cargo:rerun-if-changed=media_permissions.m");
        println!("cargo:rerun-if-changed=cookies_inject.m");
        println!("cargo:rerun-if-changed=cookie_ports.m");
        println!("cargo:rerun-if-changed=download_cookies.m");
        println!("cargo:rerun-if-changed=adblock.m");
        println!("cargo:rerun-if-changed=tor_proxy.m");
        println!("cargo:rerun-if-changed=filepanel.m");
        println!("cargo:rerun-if-changed=fullscreen.m");
        println!("cargo:rerun-if-changed=input_events.m");
        println!("cargo:rerun-if-changed=idle.m");
        println!("cargo:rerun-if-changed=wake.m");
        println!("cargo:rerun-if-changed=mouse_track.m");
        println!("cargo:rerun-if-changed=passkeys.m");
        println!("cargo:rerun-if-changed=pwsave.m");
        println!("cargo:rerun-if-changed=Even.info.plist");
        cc::Build::new()
            .file("snapshot.m")
            .file("popup_close.m")
            .file("media_permissions.m")
            .file("cookies_inject.m")
            .file("cookie_ports.m")
            .file("download_cookies.m")
            .file("adblock.m")
            .file("tor_proxy.m")
            .file("filepanel.m")
            .file("fullscreen.m")
            .file("input_events.m")
            .file("idle.m")
            .file("wake.m")
            .file("mouse_track.m")
            .file("passkeys.m")
            .file("pwsave.m")
            .flag("-fobjc-arc")
            .compile("even_native");
        println!("cargo:rustc-link-lib=framework=WebKit");
        println!("cargo:rustc-link-lib=framework=AppKit");
        // idle.m: IOKit HIDIdleTime + IOPowerSources + CoreGraphics display state.
        println!("cargo:rustc-link-lib=framework=IOKit");
        println!("cargo:rustc-link-lib=framework=CoreGraphics");
        // tor_proxy.m: nw_proxy_config_* for per-tab Tor SOCKS credentials.
        println!("cargo:rustc-link-lib=framework=Network");
        // passkeys.m: Touch ID / password confirmation for Even Passkeys.
        println!("cargo:rustc-link-lib=framework=LocalAuthentication");
    }
    tauri_build::build()
}
