//! Generate a sherpa-onnx `bpe.vocab` file from a SentencePiece `bpe.model`
//! without linking SentencePiece itself.
//!
//! The Python reference (`local_dictation/sherpa_cpu.py`) builds the vocab at
//! runtime with `sentencepiece.SentencePieceProcessor`:
//!
//! ```text
//! for i in range(len(sp)):  f"{sp.id_to_piece(i)}\t{sp.get_score(i)}\n"
//! ```
//!
//! `bpe.model` is a serialized `sentencepiece::ModelProto`. This module reads
//! just enough of the protobuf wire format to extract, in order:
//! `pieces[i].piece` (field 1, string) and `pieces[i].score` (field 2, float,
//! defaulting to 0.0 like an unset proto field), and emits the same tab
//! separated `piece<TAB>score` lines.
//!
//! The consumer is `ssentencepiece::Ssentencepiece::LoadVocab` inside the
//! sherpa-onnx static libs, which parses "token score" pairs with
//! `std::istringstream`; scores are not used for decoding, but keeping the
//! byte-identical format makes Rust and Python baselines comparable by hash.

use std::fmt;

#[derive(Debug)]
pub enum BpeError {
    /// Truncated or malformed protobuf stream.
    Malformed(&'static str),
    /// No `pieces` entries found (field 1 of ModelProto).
    EmptyModel,
}

impl fmt::Display for BpeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BpeError::Malformed(what) => write!(f, "malformed SentencePiece model: {what}"),
            BpeError::EmptyModel => write!(f, "SentencePiece model contains no pieces"),
        }
    }
}

impl std::error::Error for BpeError {}

/// One vocabulary entry as emitted into `bpe.vocab`.
#[derive(Debug, Clone, PartialEq)]
pub struct BpePiece {
    pub piece: String,
    pub score: f32,
}

/// Parse a serialized SentencePiece `ModelProto` into its pieces, in
/// vocabulary order.
pub fn parse_pieces(model_bytes: &[u8]) -> Result<Vec<BpePiece>, BpeError> {
    let mut reader = Reader::new(model_bytes);
    let mut pieces = Vec::new();
    while !reader.done() {
        let (field, wire) = reader.read_tag()?;
        match wire {
            Wire::Varint => {
                reader.read_varint()?;
            }
            Wire::Fixed64 => {
                reader.read_fixed64()?;
            }
            Wire::LengthDelimited => {
                let bytes = reader.read_length_delimited()?;
                if field == 1 {
                    pieces.push(parse_sentence_piece(bytes)?);
                }
                // Any other length-delimited field (trainer_spec,
                // normalizer_spec, extensions...) is skipped wholesale.
            }
            Wire::Fixed32 => {
                reader.read_fixed32()?;
            }
            Wire::StartGroup | Wire::EndGroup => {
                return Err(BpeError::Malformed("unexpected group wire type"));
            }
        }
    }
    if pieces.is_empty() {
        return Err(BpeError::EmptyModel);
    }
    Ok(pieces)
}

/// `sentencepiece::SentencePiece { piece = 1; score = 2; type = 3; }`
fn parse_sentence_piece(bytes: &[u8]) -> Result<BpePiece, BpeError> {
    let mut reader = Reader::new(bytes);
    let mut piece: Option<String> = None;
    let mut score: f32 = 0.0; // unset proto float defaults to 0.0
    while !reader.done() {
        let (field, wire) = reader.read_tag()?;
        match (field, wire) {
            (1, Wire::LengthDelimited) => {
                piece = Some(String::from_utf8_lossy(reader.read_length_delimited()?).into_owned());
            }
            (2, Wire::Fixed32) => {
                score = f32::from_le_bytes(reader.read_fixed32_bytes()?);
            }
            _ => {
                skip(&mut reader, wire)?;
            }
        }
    }
    let piece = piece.ok_or(BpeError::Malformed("piece without piece field"))?;
    Ok(BpePiece { piece, score })
}

fn skip(reader: &mut Reader, wire: Wire) -> Result<(), BpeError> {
    match wire {
        Wire::Varint => {
            reader.read_varint()?;
        }
        Wire::Fixed64 => {
            reader.read_fixed64()?;
        }
        Wire::Fixed32 => {
            reader.read_fixed32()?;
        }
        Wire::LengthDelimited => {
            reader.read_length_delimited()?;
        }
        Wire::StartGroup | Wire::EndGroup => {}
    }
    Ok(())
}

/// Render the whole vocab exactly like the Python reference: one
/// `piece\tscore` line per piece, in vocabulary order, newline terminated.
pub fn generate(model_bytes: &[u8]) -> Result<String, BpeError> {
    let pieces = parse_pieces(model_bytes)?;
    let mut out = String::with_capacity(pieces.len() * 24);
    for piece in &pieces {
        out.push_str(&piece.piece);
        out.push('\t');
        out.push_str(&python_float_repr(piece.score));
        out.push('\n');
    }
    Ok(out)
}

/// Format an f32 the way CPython's `str(float(f32))` renders it: shortest
/// round-trip decimal, correctly rounded with ties-to-even (matching
/// CPython's dtoa), ".0" appended for integral values, exponential notation
/// outside [1e-4, 1e16). Scores in trained models live in a narrow range;
/// the exact path covers the full f32 range via checked u128 arithmetic.
pub fn python_float_repr(value: f32) -> String {
    let value = value as f64;
    if value.is_nan() {
        return "nan".into();
    }
    if value.is_infinite() {
        return if value > 0.0 {
            "inf".into()
        } else {
            "-inf".into()
        };
    }
    if value == 0.0 {
        // Preserve the sign of negative zero like Python does.
        return if value.is_sign_negative() {
            "-0.0"
        } else {
            "0.0"
        }
        .to_string();
    }
    let sign = if value.is_sign_negative() { "-" } else { "" };
    let abs = value.abs();

    // Decimal exponent d with 10^d <= abs < 10^(d+1); Rust's LowerExp gives
    // the exact leading-digit position for the shortest representation.
    let exp_text = format!("{:e}", abs);
    let d: i32 = exp_text
        .split_once('e')
        .and_then(|(_, exp)| exp.parse().ok())
        .expect("LowerExp exponent parses");

    // Decompose abs = m * 2^e2.
    let bits = abs.to_bits();
    let biased = ((bits >> 52) & 0x7ff) as i32;
    let mantissa_mask = (1u64 << 52) - 1;
    let (m, e2) = if biased == 0 {
        (bits & mantissa_mask, -1074i32)
    } else {
        ((bits & mantissa_mask) | (1u64 << 52), biased - 1075)
    };

    // Smallest precision L whose correctly rounded L-digit decimal
    // round-trips back to the same double.
    for l in 1..=17usize {
        let s = d - (l as i32) + 1;
        let Some(n) = round_div_pow10(m, e2, s) else {
            continue;
        };
        let candidate = render_decimal(n, s);
        if candidate.parse::<f64>().ok() == Some(abs) {
            return python_style(sign, &n.to_string(), s, d);
        }
    }
    // 17 significant digits always round-trip an f64; defensive fallback.
    let text = format!("{abs:.17e}");
    let (mantissa, exp) = text.split_once('e').expect("17e always has exponent");
    let exponent: i32 = exp.parse().expect("exponent parses");
    let n_str: String = mantissa.chars().filter(|c| *c != '.').collect();
    let s = exponent - (n_str.len() as i32 - 1);
    python_style(sign, &n_str, s, exponent)
}

/// round(m * 2^e2 / 10^s) with ties-to-even, or None on arithmetic overflow.
///
/// The small-value branch (s < 0) can need more than 128 bits because
/// m * 5^t overflows u128 for tiny exponents; it runs on [`U256`].
fn round_div_pow10(m: u64, e2: i32, s: i32) -> Option<u128> {
    if s >= 0 {
        let p5 = pow5(s)?;
        let e = e2 - s;
        if e >= 0 {
            let num = (m as u128).checked_shl(e as u32)?;
            Some(round_ties_even(num / p5, num % p5, p5))
        } else {
            let den = (1u128).checked_shl((-e) as u32)?.checked_mul(p5)?;
            let m128 = m as u128;
            Some(round_ties_even(m128 / den, m128 % den, den))
        }
    } else {
        let t = (-s) as u32;
        let p5 = pow5_256(t);
        let e = e2 + t as i32;
        if e >= 0 {
            // Exact integer: m * 2^e * 5^t. Equals v * 10^t < 10^(l) so it
            // fits u128 whenever the decomposition is sane.
            let num = U256::from_u64(m).shl(e as u32).mul(p5);
            u128::try_from(num).ok()
        } else {
            let k = (-e) as u32;
            let num = U256::from_u64(m).mul(pow5_256(t));
            let (q, r) = num.shr_with_rem(k);
            let den = U256::from_u128(1).shl(k);
            round_ties_even_256(q, &r, &den)
        }
    }
}

/// Round q + r/den to the nearest integer; exact halves go to the even side.
fn round_ties_even(q: u128, r: u128, den: u128) -> u128 {
    if r + r > den || (r + r == den && (q & 1) == 1) {
        q + 1
    } else {
        q
    }
}

fn round_ties_even_256(q: u128, r: &U256, den: &U256) -> Option<u128> {
    let doubled = r.add(*r)?;
    if doubled.gt(den) || (doubled.eq(den) && (q & 1) == 1) {
        Some(q + 1)
    } else {
        Some(q)
    }
}

fn pow5(s: i32) -> Option<u128> {
    let mut result = 1u128;
    for _ in 0..s {
        result = result.checked_mul(5)?;
    }
    Some(result)
}

/// 5^s as a 256-bit value (s up to 110 keeps the result in range).
fn pow5_256(s: u32) -> U256 {
    let mut result = U256::from_u128(1);
    let factor = U256::from_u128(5);
    for _ in 0..s {
        result = result.mul(factor);
    }
    result
}

/// Minimal 256-bit unsigned integer supporting the operations needed for
/// exact decimal rounding of tiny f64 values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct U256 {
    lo: u128,
    hi: u128,
}

const MASK64: u128 = (1u128 << 64) - 1;

impl U256 {
    fn from_u64(value: u64) -> Self {
        Self {
            lo: value as u128,
            hi: 0,
        }
    }

    fn from_u128(value: u128) -> Self {
        Self { lo: value, hi: 0 }
    }

    /// Schoolbook 256x256 -> 256 multiply (high 256 bits discarded).
    fn mul(&self, other: Self) -> Self {
        let a = [
            self.lo as u64 as u128 as u64 as u128,
            ((self.lo >> 64) & MASK64) as u64 as u128,
            (self.hi & MASK64) as u64 as u128,
            ((self.hi >> 64) & MASK64) as u64 as u128,
        ];
        let b = [
            other.lo as u64 as u128 as u64 as u128,
            ((other.lo >> 64) & MASK64) as u64 as u128,
            (other.hi & MASK64) as u64 as u128,
            ((other.hi >> 64) & MASK64) as u64 as u128,
        ];
        let mut acc = [0u128; 8];
        for i in 0..4 {
            for j in 0..4 {
                let mut add: u128 = a[i] * b[j];
                let mut slot = i + j;
                loop {
                    let (sum, carry) = acc[slot].overflowing_add(add);
                    acc[slot] = sum;
                    if !carry {
                        break;
                    }
                    add = 1;
                    slot += 1;
                }
            }
        }
        // Normalize limb carries.
        let mut carry: u128 = 0;
        let mut limbs = [0u128; 4];
        for k in 0..4 {
            let total = acc[k] + carry;
            limbs[k] = total & MASK64;
            carry = total >> 64;
        }
        Self {
            lo: limbs[0] | (limbs[1] << 64),
            hi: limbs[2] | (limbs[3] << 64),
        }
    }

    fn shl(&self, bits: u32) -> Self {
        if bits == 0 {
            *self
        } else if bits >= 128 {
            Self {
                lo: 0,
                hi: self.lo << (bits - 128),
            }
        } else {
            Self {
                lo: self.lo << bits,
                hi: (self.hi << bits) | (self.lo >> (128 - bits)),
            }
        }
    }

    /// Shift right, returning (quotient, remainder bits below the shift).
    fn shr_with_rem(&self, bits: u32) -> (u128, U256) {
        if bits == 0 {
            // Callers never use this (quotient would not fit u128); keep it
            // defined anyway.
            (self.lo, U256 { lo: 0, hi: 0 })
        } else if bits < 128 {
            let q = (self.hi << (128 - bits)) | (self.lo >> bits);
            (
                q,
                U256 {
                    lo: self.lo & ((1u128 << bits) - 1),
                    hi: 0,
                },
            )
        } else if bits == 128 {
            (self.hi, U256 { lo: self.lo, hi: 0 })
        } else {
            let shift = bits - 128;
            let q = self.hi >> shift;
            // Remainder = low `bits` bits: all of `lo` plus the low `shift`
            // bits of `hi`.
            let rem = U256 {
                lo: self.lo,
                hi: self.hi & ((1u128 << shift) - 1),
            };
            (q, rem)
        }
    }

    fn add(&self, other: Self) -> Option<Self> {
        let lo = self.lo.wrapping_add(other.lo);
        let carry = (lo < self.lo) as u128;
        let hi = self.hi.checked_add(other.hi)?.checked_add(carry)?;
        Some(Self { lo, hi })
    }

    fn gt(&self, other: &Self) -> bool {
        (self.hi, self.lo) > (other.hi, other.lo)
    }

    fn eq(&self, other: &Self) -> bool {
        self.hi == other.hi && self.lo == other.lo
    }
}

impl TryFrom<U256> for u128 {
    type Error = ();
    fn try_from(value: U256) -> Result<Self, Self::Error> {
        if value.hi == 0 {
            Ok(value.lo)
        } else {
            Err(())
        }
    }
}

/// Render n * 10^s as an unsigned fixed-point decimal string.
fn render_decimal(n: u128, s: i32) -> String {
    let digits = n.to_string();
    if s >= 0 {
        let mut out = digits;
        for _ in 0..s {
            out.push('0');
        }
        out
    } else {
        let point = (-s) as usize;
        if digits.len() > point {
            let split = digits.len() - point;
            format!("{}.{}", &digits[..split], &digits[split..])
        } else {
            let mut out = String::from("0.");
            for _ in 0..(point - digits.len()) {
                out.push('0');
            }
            out.push_str(&digits);
            out
        }
    }
}

/// Assemble the final Python-style string. `n_str` is the round-tripping
/// significand (value = n * 10^s) and `d` the decimal exponent of the value.
/// Fixed notation for -4 <= d < 16, exponential otherwise.
fn python_style(sign: &str, n_str: &str, s: i32, d: i32) -> String {
    if (-4..16).contains(&d) {
        let candidate = render_decimal(n_str.parse::<u128>().expect("n fits u128"), s);
        let mut text = String::from(sign);
        text.push_str(&candidate);
        if !text.contains('.') {
            text.push_str(".0");
        }
        return text;
    }
    // Exponential notation: strip non-significant trailing zeros; the
    // leading-digit exponent follows from the significand length and scale.
    let digits = n_str.trim_end_matches('0');
    let exponent = (n_str.len() as i32 - 1) + s;
    let mantissa = if digits.len() == 1 {
        digits.to_string()
    } else {
        format!("{}.{}", &digits[..1], &digits[1..])
    };
    format!("{sign}{mantissa}e{exponent:+03}")
}

// ---------------------------------------------------------------------------
// Minimal protobuf wire reader.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
enum Wire {
    Varint = 0,
    Fixed64 = 1,
    LengthDelimited = 2,
    StartGroup = 3,
    EndGroup = 4,
    Fixed32 = 5,
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn done(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    fn read_varint(&mut self) -> Result<u64, BpeError> {
        let mut result: u64 = 0;
        let mut shift = 0u32;
        loop {
            let byte = *self
                .bytes
                .get(self.pos)
                .ok_or(BpeError::Malformed("truncated varint"))?;
            self.pos += 1;
            result |= ((byte & 0x7f) as u64) << shift;
            if byte & 0x80 == 0 {
                return Ok(result);
            }
            shift += 7;
            if shift >= 64 {
                return Err(BpeError::Malformed("varint too long"));
            }
        }
    }

    fn read_tag(&mut self) -> Result<(u64, Wire), BpeError> {
        let tag = self.read_varint()?;
        let wire = match tag & 7 {
            0 => Wire::Varint,
            1 => Wire::Fixed64,
            2 => Wire::LengthDelimited,
            3 => Wire::StartGroup,
            4 => Wire::EndGroup,
            5 => Wire::Fixed32,
            other => unreachable!("wire type {other} masked to 0..=5"),
        };
        Ok((tag >> 3, wire))
    }

    fn read_fixed32(&mut self) -> Result<(), BpeError> {
        self.read_fixed32_bytes()?;
        Ok(())
    }

    fn read_fixed32_bytes(&mut self) -> Result<[u8; 4], BpeError> {
        let end = self.pos + 4;
        let slice = self
            .bytes
            .get(self.pos..end)
            .ok_or(BpeError::Malformed("truncated fixed32"))?;
        self.pos = end;
        Ok([slice[0], slice[1], slice[2], slice[3]])
    }

    fn read_fixed64(&mut self) -> Result<(), BpeError> {
        let end = self.pos + 8;
        self.bytes
            .get(self.pos..end)
            .ok_or(BpeError::Malformed("truncated fixed64"))?;
        self.pos = end;
        Ok(())
    }

    fn read_length_delimited(&mut self) -> Result<&'a [u8], BpeError> {
        let len = self.read_varint()? as usize;
        let end = self.pos + len;
        let slice = self
            .bytes
            .get(self.pos..end)
            .ok_or(BpeError::Malformed("truncated length-delimited field"))?;
        self.pos = end;
        Ok(slice)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn varint(mut value: u64) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let mut byte = (value & 0x7f) as u8;
            value >>= 7;
            if value != 0 {
                byte |= 0x80;
            }
            out.push(byte);
            if value == 0 {
                return out;
            }
        }
    }

    fn tag(field: u64, wire: u64) -> Vec<u8> {
        varint((field << 3) | wire)
    }

    fn piece(piece: &str, score: Option<f32>) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&tag(1, 2));
        out.extend_from_slice(&varint(piece.len() as u64));
        out.extend_from_slice(piece.as_bytes());
        if let Some(score) = score {
            out.extend_from_slice(&tag(2, 5));
            out.extend_from_slice(&score.to_le_bytes());
        }
        out
    }

    #[test]
    fn parses_pieces_in_order_with_default_score() {
        let mut model = Vec::new();
        // trainer_spec-like field 2 (length delimited) must be skipped.
        model.extend_from_slice(&tag(2, 2));
        model.extend_from_slice(&varint(3));
        model.extend_from_slice(b"abc");
        for (text, score) in [("<blk>", Some(0.0)), ("▁", Some(-1.25)), ("a", None)] {
            model.extend_from_slice(&tag(1, 2));
            let body = piece(text, score);
            model.extend_from_slice(&varint(body.len() as u64));
            model.extend_from_slice(&body);
        }
        let parsed = parse_pieces(&model).unwrap();
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].piece, "<blk>");
        assert_eq!(parsed[0].score, 0.0);
        assert_eq!(parsed[1].piece, "▁");
        assert_eq!(parsed[1].score, -1.25);
        assert_eq!(parsed[2].piece, "a");
        assert_eq!(parsed[2].score, 0.0);
    }

    #[test]
    fn generates_python_style_lines() {
        let mut model = Vec::new();
        for (text, score) in [("<blk>", 0.0f32), ("J", -14.475981712341309)] {
            model.extend_from_slice(&tag(1, 2));
            let body = piece(text, Some(score));
            model.extend_from_slice(&varint(body.len() as u64));
            model.extend_from_slice(&body);
        }
        let vocab = generate(&model).unwrap();
        assert_eq!(vocab, "<blk>\t0.0\nJ\t-14.475981712341309\n");
    }

    #[test]
    fn float_repr_matches_python() {
        assert_eq!(python_float_repr(0.0), "0.0");
        assert_eq!(python_float_repr(-0.0), "-0.0");
        assert_eq!(python_float_repr(1.0), "1.0");
        assert_eq!(
            python_float_repr(-14.475981712341309),
            "-14.475981712341309"
        );
        assert_eq!(python_float_repr(-5.0), "-5.0");
        assert_eq!(python_float_repr(0.5), "0.5");
        // f32 1e-5 widened to f64 is 9.999999747378752e-06, which is exactly
        // what CPython's str(float(f32)) prints.
        assert_eq!(python_float_repr(1e-5), "9.999999747378752e-06");
        assert_eq!(python_float_repr(1.5e16), "1.5000000408846336e+16");
    }

    #[test]
    fn empty_model_errors() {
        assert!(matches!(parse_pieces(&[]), Err(BpeError::EmptyModel)));
    }

    #[test]
    fn truncated_input_errors() {
        let mut model = Vec::new();
        model.extend_from_slice(&tag(1, 2));
        model.extend_from_slice(&varint(10)); // claims 10 bytes, only 2 present
        model.extend_from_slice(b"ab");
        assert!(parse_pieces(&model).is_err());
    }

    /// Byte-identity check against a sentencepiece-generated reference.
    /// Skipped unless both environment variables point at real files:
    ///   LD_BPE_MODEL=/path/to/bpe.model
    ///   LD_REF_BPE_VOCAB=/path/to/reference-bpe.vocab
    #[test]
    fn matches_python_reference_when_provided() {
        let Ok(model_path) = std::env::var("LD_BPE_MODEL") else {
            return;
        };
        let Ok(reference_path) = std::env::var("LD_REF_BPE_VOCAB") else {
            return;
        };
        let bytes = std::fs::read(&model_path).expect("read bpe.model");
        let generated = generate(&bytes).expect("generate vocab");
        let reference = std::fs::read_to_string(&reference_path).expect("read reference");
        assert_eq!(
            generated, reference,
            "bpe.vocab differs from sentencepiece reference"
        );
    }
}
