fn main() {
    #[cfg(feature = "gui")]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        let source = "src/gui/freetype/raster.c";
        println!("cargo:rerun-if-changed={source}");
        // GNU ld with --as-needed must see the raster archive before pkg-config
        // emits the libraries that resolve its symbols.
        let raster = "teatime_raster";
        println!("cargo:rustc-link-lib=static={raster}");
        let library = pkg_config::probe_library("freetype2")
            .expect("install the FreeType development headers and pkg-config for the Linux GUI");
        let fontconfig = pkg_config::probe_library("fontconfig")
            .expect("install the Fontconfig development headers for the Linux GUI");
        let mut build = cc::Build::new();
        if let Ok(hb) = pkg_config::Config::new()
            .atleast_version("1.0.5")
            .probe("harfbuzz")
        {
            build
                .includes(hb.include_paths)
                .define("HAVE_HB_HEADERS", None);
        } else {
            println!("cargo:rerun-if-changed=src/gui/freetype/hb_abi.h");
            println!("cargo:rustc-link-lib=dylib:+verbatim=libharfbuzz.so.0");
        }
        let objects = build
            .file(source)
            .includes(library.include_paths)
            .includes(fontconfig.include_paths)
            .compile_intermediates();
        let archive = build.create_archive(raster, objects);
        let dir = archive.parent().expect("cc creates the archive in OUT_DIR");
        println!("cargo:rustc-link-search=native={}", dir.display());
    }
}
