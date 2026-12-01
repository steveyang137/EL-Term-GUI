fn main() {
    println!("cargo:rerun-if-changed=src/transport/hs_usb.c");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        let usb = pkg_config::probe_library("libusb-1.0")
            .expect("Linux HS_R3 needs libusb-1.0 development files");
        cc::Build::new()
            .file("src/transport/hs_usb.c")
            .includes(usb.include_paths)
            .std("c11")
            .compile("elterm_hs");
    }
}
