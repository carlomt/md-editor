// The portable modules are only exercised by tests on other systems.
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

mod edit;
mod export;
mod markdown;
mod table;
mod wysiwyg;

#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "macos")]
fn main() {
    macos::run();
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("MD Editor only runs on macOS.");
    std::process::exit(1);
}

#[cfg(test)]
mod tests {
    #[test]
    fn bundle_version_matches_the_crate() {
        let plist = include_str!("../resources/Info.plist");
        let version = concat!("<string>", env!("CARGO_PKG_VERSION"), "</string>");
        assert!(plist.contains(version), "update resources/Info.plist");
    }
}
