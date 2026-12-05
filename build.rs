// Embeds the app icon into the Windows executable; a no-op elsewhere.
fn main() {
    println!("cargo:rerun-if-changed=assets/logo/hive.rc");
    println!("cargo:rerun-if-changed=assets/logo/hive.ico");
    // rc.exe runs from the crate root, windres from the .rc file's folder:
    // the include dir lets "hive.ico" resolve for both.
    embed_resource::compile(
        "assets/logo/hive.rc",
        embed_resource::ParamsIncludeDirs(&["assets/logo"]),
    )
    .manifest_optional()
    .expect("failed to embed the app icon (assets/logo/hive.rc)");
}
