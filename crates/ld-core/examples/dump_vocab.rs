fn main() {
    let bytes = std::fs::read(std::env::args().nth(1).unwrap()).unwrap();
    let vocab = ld_core::bpe_vocab::generate(&bytes).unwrap();
    print!("{vocab}");
}
