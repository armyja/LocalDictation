use std::io::{self, Read};
fn main() {
    let mut input = String::new();
    io::stdin().lock().read_to_string(&mut input).unwrap();
    for line in input.lines() {
        let bytes = hex::decode(line.trim()).unwrap();
        let value = f32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        println!("{}", ld_core::bpe_vocab::python_float_repr(value));
    }
}
mod hex {
    pub fn decode(s: &str) -> Result<Vec<u8>, ()> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(|_| ()))
            .collect()
    }
}
