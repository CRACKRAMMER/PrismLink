use std::path::Path;

fn main() {
    println!("cargo::rustc-check-cfg=cfg(prismlink_has_web_dist)");
    let dist_index = Path::new("../../apps/web/dist/index.html");
    println!("cargo:rerun-if-changed=../../apps/web/dist/index.html");
    if dist_index.exists() {
        println!("cargo:rustc-cfg=prismlink_has_web_dist");
    }
}
