fn main() {
    println!("cargo:rerun-if-changed=shelbay.rc");
    println!("cargo:rerun-if-changed=../icons/shelbay.ico");
    embed_resource::compile_for("shelbay.rc", ["newterminal-native"], embed_resource::NONE)
        .manifest_required()
        .unwrap();
}
