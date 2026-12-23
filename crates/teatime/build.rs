fn main() {
    #[cfg(feature = "gui")]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        let source = "src/gui/freetype/raster.c";
        println!("cargo:rerun-if-changed={source}");
        let library = pkg_config::probe_library("freetype2")
            .expect("install the FreeType development headers and pkg-config for the Linux GUI");
        cc::Build::new()
            .file(source)
            .includes(library.include_paths)
            .compile("teatime_raster");
    }
}
