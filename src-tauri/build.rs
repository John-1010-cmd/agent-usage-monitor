fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
        let object = out.join("macos_login.o");
        println!("cargo:rerun-if-changed=src/macos_login.m");
        assert!(
            std::process::Command::new("/usr/bin/clang")
                .args([
                    "-target",
                    &std::env::var("TARGET").unwrap(),
                    "-fobjc-arc",
                    "-c",
                    "src/macos_login.m",
                    "-o"
                ])
                .arg(&object)
                .status()
                .expect("compile native login adapter")
                .success()
        );
        assert!(
            std::process::Command::new("/usr/bin/libtool")
                .args(["-static", "-o"])
                .arg(out.join("libaum_login.a"))
                .arg(&object)
                .status()
                .expect("archive native login adapter")
                .success()
        );
        println!("cargo:rustc-link-search=native={}", out.display());
        println!("cargo:rustc-link-lib=static=aum_login");
        println!("cargo:rustc-link-lib=framework=ServiceManagement");
        println!("cargo:rustc-link-lib=framework=Foundation");
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        let mut sources = vec!["src/macos_status.m", "src/macos_source_icons.m"];
        if std::env::var_os("CARGO_CFG_DEBUG_ASSERTIONS").is_some() {
            sources.extend(["tests/support/alpha_snapshot.m", "src/macos_power.m"]);
        }
        for input in sources {
            let object = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap())
                .join(std::path::Path::new(input).file_name().unwrap())
                .with_extension("o");
            println!("cargo:rerun-if-changed={input}");
            let mut compiler = std::process::Command::new("/usr/bin/clang");
            if input == "src/macos_status.m"
                && std::env::var_os("CARGO_CFG_DEBUG_ASSERTIONS").is_some()
            {
                compiler.arg("-DAUM_DEBUG_STATUS=1");
            }
            let status = compiler
                .args([
                    "-target",
                    &std::env::var("TARGET").unwrap(),
                    "-fobjc-arc",
                    "-fblocks",
                    "-c",
                    input,
                    "-o",
                ])
                .arg(&object)
                .status()
                .expect("compile macOS window support");
            assert!(
                status.success(),
                "macOS window support compilation failed: {input}"
            );
            println!(
                "cargo:rustc-link-arg-bin=agent-usage-monitor={}",
                object.display()
            );
        }
    }
    let manifest = tauri_build::AppManifest::new().commands(&[
        "read_dashboard",
        "read_sync_status",
        "read_sample_preview",
        "beta_status",
        "beta_authorize_read",
        "beta_preview_import",
        "beta_confirm_import",
        "beta_cancel_import",
        "beta_read_receipt",
        "beta_cancel_operation",
        "beta_authorize_follow",
        "beta_control_collection",
        "beta_prepare_maintenance",
        "beta_cancel_maintenance",
        "beta_save_prices",
        "beta_backfill",
        "beta_backup",
        "beta_restore",
        "beta_rebuild",
        "beta_rollback",
        "beta_login_preference",
    ]);
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(manifest))
        .expect("failed to build Tauri application manifest");
}
