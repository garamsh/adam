fn main() {
    let fds = protox::compile(["proto/fastpath.proto"], ["proto"]).unwrap();
    tonic_prost_build::configure().compile_fds(fds).unwrap();
    println!("cargo:rerun-if-changed=proto");
}
