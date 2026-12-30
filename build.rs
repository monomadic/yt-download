fn main() {
    println!("cargo:rerun-if-changed=src/apple.m");
    let mut build = cc::Build::new();
    if std::env::var_os("CARGO_FEATURE_UI").is_some() {
        build.define("PREVIEWS", None);
        for framework in ["Foundation", "AVFoundation", "CoreGraphics", "ImageIO"] {
            println!("cargo:rustc-link-lib=framework={framework}");
        }
    }
    build
        .file("src/apple.m")
        .flag("-fobjc-arc")
        .compile("apple_media");
    println!("cargo:rustc-link-lib=framework=CoreMedia");
    println!("cargo:rustc-link-lib=framework=CoreFoundation");
}
