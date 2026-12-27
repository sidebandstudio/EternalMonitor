//! Links the C runtime into the DLL. Windows' camera service loads it, and
//! must not need VCRUNTIME140.dll from us or from another program.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let msvc = std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
        && std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows");
    if !msvc {
        return;
    }
    for arg in [
        // Replace the DLL CRT import libraries with their static versions.
        "/NODEFAULTLIB:msvcrt.lib",
        "/NODEFAULTLIB:msvcrtd.lib",
        "/NODEFAULTLIB:vcruntime.lib",
        "/NODEFAULTLIB:vcruntimed.lib",
        "/NODEFAULTLIB:ucrt.lib",
        "/NODEFAULTLIB:ucrtd.lib",
        "/DEFAULTLIB:libcmt.lib",
        "/DEFAULTLIB:libvcruntime.lib",
        "/DEFAULTLIB:libucrt.lib",
        // 0x800 = LOAD_LIBRARY_SEARCH_SYSTEM32 for every static import.
        "/DEPENDENTLOADFLAG:0x800",
        // The two exports needn't be private: nobody links against this DLL.
        "/IGNORE:4104",
    ] {
        println!("cargo:rustc-cdylib-link-arg={arg}");
    }
}
