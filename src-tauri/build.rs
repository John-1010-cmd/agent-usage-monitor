fn main() {
    let manifest = tauri_build::AppManifest::new().commands(&[
        "read_dashboard",
        "read_sync_status",
        "read_sample_preview",
    ]);
    tauri_build::try_build(tauri_build::Attributes::new().app_manifest(manifest))
        .expect("failed to build Tauri application manifest");
}
