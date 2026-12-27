fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    println!("cargo:rerun-if-changed=../../../assets/app.rc");
    println!("cargo:rerun-if-changed=../../../assets/branding/zap.ico");
    std::env::set_current_dir("../../..").expect("Zap source root");
    let _ = embed_resource::compile_for("assets/app.rc", ["zapg"], embed_resource::NONE);
}
