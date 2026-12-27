fn main() {
    println!("cargo:rerun-if-changed=assets/app.rc");
    println!("cargo:rerun-if-changed=assets/branding/zap.ico");
    let _ = embed_resource::compile("assets/app.rc", embed_resource::NONE);
}
