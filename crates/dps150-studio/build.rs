// SPDX-License-Identifier: GPL-3.0-only
//! Gives the Windows executable its icon and version information.

fn main() {
    println!("cargo:rerun-if-changed=assets/icon/icon.ico");
    println!("cargo:rerun-if-changed=locales");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon/icon.ico");
        res.set("ProductName", "DPS150 Studio");
        res.set("FileDescription", "DPS150 Studio");
        res.set("LegalCopyright", "© 2026 firepinn, GPL-3.0-only");
        res.compile().expect("Windows resources");
    }
}
