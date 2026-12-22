//! Packs the encoder's model for the Windows program (`index::unpacked`): 0.4 MB less.

fn main() {
    let model = "../crag-find/model/encoder.bin";
    println!("cargo:rerun-if-changed={model}");
    println!("cargo:rerun-if-changed=build.rs");
    let bytes = std::fs::read(model).expect("the encoder's model");
    let packed = zstd::bulk::compress(&bytes, 9).expect("packing it");
    let to = std::env::var("OUT_DIR").expect("cargo says where to");
    std::fs::write(format!("{to}/encoder.zst"), packed).expect("writing it");
}
