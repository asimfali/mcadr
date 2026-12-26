fn main() {
    println!("cargo:rerun-if-changed=../../assets/icon/mcadr.ico");
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../assets/icon/mcadr.ico");
        res.compile().expect("failed to compile Windows icon resource");
    }
}
