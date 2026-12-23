//! CPace, how a short typed code becomes a full-size key: suite
//! `CPACE-X25519-SHA512` of `draft-irtf-cfrg-cpace-21`, with the
//! initiator-responder transcript. The iPad is the initiator.
//!
//! Each side maps the code and both ids to a point `g` ([`generator`]),
//! sends `Y = X25519(y, g)` for a random `y` ([`Share`]), and hashes what
//! they then have in common with everything both said ([`Share::isk`]).
//! X25519 comes from `curve25519-dalek`; the map (Elligator 2) needs the
//! field's arithmetic, which is here. All of it takes the same time for
//! every code.

use curve25519_dalek::montgomery::MontgomeryPoint;
use subtle::{Choice, ConditionallySelectable, ConstantTimeEq};

use super::{lv_cat, Key32, Random, Zeroizing};

/// The draft's name for the group.
const DSI: &[u8] = b"CPace255";
const DSI_ISK: &[u8] = b"CPace255_ISK";
/// SHA-512's input block.
const HASH_BLOCK: usize = 128;

/// An element of GF(2^255 - 19), in five limbs of 51 bits. Every operation
/// leaves them below 2^52.
#[derive(Clone, Copy)]
struct Fe([u64; 5]);

const LOW_51: u64 = (1 << 51) - 1;
/// (2^255 - 19) - 2, little-endian: this power is the inverse.
const INVERT: [u8; 32] = power(0xEB, 0x7F);
/// ((2^255 - 19) - 1) / 2: this power is 1 for a square and -1 for any other.
const IS_SQUARE: [u8; 32] = power(0xF6, 0x3F);

const fn power(first: u8, last: u8) -> [u8; 32] {
    let mut bytes = [0xFF; 32];
    bytes[0] = first;
    bytes[31] = last;
    bytes
}

impl Fe {
    const ONE: Self = Self([1, 0, 0, 0, 0]);
    /// The curve's `A`.
    const A: Self = Self([486_662, 0, 0, 0, 0]);

    /// Bit 255 is ignored, as X25519 does.
    fn from_bytes(bytes: &Key32) -> Self {
        let word = |at: usize| u64::from_le_bytes(bytes[at..at + 8].try_into().expect("8 bytes"));
        Self([
            word(0) & LOW_51,
            (word(6) >> 3) & LOW_51,
            (word(12) >> 6) & LOW_51,
            (word(19) >> 1) & LOW_51,
            (word(24) >> 12) & LOW_51,
        ])
    }

    fn to_bytes(self) -> Key32 {
        let mut l = self.carried().0;
        // Whether it is 2^255 - 19 or more, which is taken off once.
        let mut over = (l[0] + 19) >> 51;
        for limb in &l[1..] {
            over = (limb + over) >> 51;
        }
        l[0] += 19 * over;
        for i in 0..4 {
            l[i + 1] += l[i] >> 51;
            l[i] &= LOW_51;
        }
        l[4] &= LOW_51;
        let words = [
            l[0] | l[1] << 51,
            l[1] >> 13 | l[2] << 38,
            l[2] >> 26 | l[3] << 25,
            l[3] >> 39 | l[4] << 12,
        ];
        let mut out = [0u8; 32];
        for (bytes, word) in out.chunks_exact_mut(8).zip(words) {
            bytes.copy_from_slice(&word.to_le_bytes());
        }
        out
    }

    fn carried(self) -> Self {
        let mut l = self.0;
        let top = l[4] >> 51;
        l[4] &= LOW_51;
        l[0] += 19 * top;
        for i in 0..4 {
            l[i + 1] += l[i] >> 51;
            l[i] &= LOW_51;
        }
        Self(l)
    }

    fn plus(self, other: Self) -> Self {
        Self(std::array::from_fn(|i| self.0[i] + other.0[i])).carried()
    }

    fn negated(self) -> Self {
        // 16 times the prime, less the limbs.
        let sixteen_p = |i: usize| {
            if i == 0 {
                (LOW_51 - 18) << 4
            } else {
                LOW_51 << 4
            }
        };
        Self(std::array::from_fn(|i| sixteen_p(i) - self.0[i])).carried()
    }

    fn times(self, other: Self) -> Self {
        let (a, b) = (self.0, other.0);
        let mut sums = [0u128; 5];
        for i in 0..5 {
            for j in 0..5 {
                let product = u128::from(a[i]) * u128::from(b[j]);
                // 2^255 is 19.
                let wrap = if i + j >= 5 { 19 } else { 1 };
                sums[(i + j) % 5] += product * wrap;
            }
        }
        let mut out = [0u64; 5];
        let mut carry = 0u128;
        for i in 0..5 {
            let sum = sums[i] + carry;
            out[i] = sum as u64 & LOW_51;
            carry = sum >> 51;
        }
        let low = u128::from(out[0]) + 19 * carry;
        out[0] = low as u64 & LOW_51;
        out[1] += (low >> 51) as u64;
        Self(out)
    }

    /// To a fixed, public `exponent`.
    fn to_the(self, exponent: &[u8; 32]) -> Self {
        let mut out = Self::ONE;
        for bit in (0..255).rev() {
            out = out.times(out);
            if exponent[bit / 8] >> (bit % 8) & 1 == 1 {
                out = out.times(self);
            }
        }
        out
    }

    fn select(a: Self, b: Self, choice: Choice) -> Self {
        Self(std::array::from_fn(|i| {
            u64::conditional_select(&a.0[i], &b.0[i], choice)
        }))
    }
}

/// The curve point's u-coordinate for a field element (Elligator 2, with the
/// non-square 2).
fn elligator2(r: &Key32) -> Key32 {
    let r = Fe::from_bytes(r);
    let square = r.times(r);
    let v = Fe::A
        .negated()
        .times(Fe::ONE.plus(square.plus(square)).to_the(&INVERT));
    // v^3 + A v^2 + v
    let y2 = v.times(v.times(v.plus(Fe::A)).plus(Fe::ONE));
    let is_square = y2.to_the(&IS_SQUARE).to_bytes().ct_eq(&Fe::ONE.to_bytes());
    Fe::select(v.plus(Fe::A).negated(), v, is_square).to_bytes()
}

fn sha512(data: &[u8]) -> Zeroizing<[u8; 64]> {
    let hash = ring::digest::digest(&ring::digest::SHA512, data);
    Zeroizing::new(hash.as_ref().try_into().expect("SHA-512 is 64 bytes"))
}

/// The point for a code `prs`, the ids `ci` and the session `sid`.
pub fn generator(prs: &[u8], ci: &[u8], sid: &[u8]) -> Zeroizing<Key32> {
    // The code's block is the same length for every code.
    let padding = HASH_BLOCK.saturating_sub(1 + lv_cat(&[prs]).len() + lv_cat(&[DSI]).len());
    let text = Zeroizing::new(lv_cat(&[DSI, prs, &vec![0; padding], ci, sid]));
    let hash = sha512(&text);
    Zeroizing::new(elligator2(hash[..32].try_into().expect("32 of 64 bytes")))
}

/// What both sides said, in order: each one's point and what it adds.
pub fn transcript(ya: &Key32, ada: &[u8], yb: &Key32, adb: &[u8]) -> Vec<u8> {
    lv_cat(&[ya, ada, yb, adb])
}

/// One side's part of an exchange.
pub struct Share {
    secret: Zeroizing<Key32>,
    /// `Y`, for the other side.
    pub point: Key32,
}

impl Share {
    pub fn new(generator: &Key32, rng: &mut dyn Random) -> Self {
        let mut secret = Zeroizing::new([0u8; 32]);
        rng.fill(&mut *secret);
        Self::with(secret, generator)
    }

    fn with(secret: Zeroizing<Key32>, generator: &Key32) -> Self {
        let point = MontgomeryPoint(*generator).mul_clamped(*secret).0;
        Self { secret, point }
    }

    /// The key, the same on both sides if they had the same code, ids,
    /// session and `transcript`. `None` for a point that has no part in a
    /// real exchange.
    pub fn isk(self, theirs: &Key32, sid: &[u8], transcript: &[u8]) -> Option<Zeroizing<[u8; 64]>> {
        let k = Zeroizing::new(MontgomeryPoint(*theirs).mul_clamped(*self.secret).0);
        if bool::from(k.ct_eq(&[0; 32])) {
            return None;
        }
        let mut text = Zeroizing::new(lv_cat(&[DSI_ISK, sid, &*k]));
        text.extend_from_slice(transcript);
        Some(sha512(&text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex<const N: usize>(text: &str) -> [u8; N] {
        assert_eq!(text.len(), 2 * N);
        std::array::from_fn(|i| u8::from_str_radix(&text[2 * i..2 * i + 2], 16).expect("hex"))
    }

    const SID: &str = "7e4b4791d6a8ef019b936c79fb7f2c57";
    const YA: &str = "21b4f4bd9e64ed355c3eb676a28ebedaf6d8f17bdc365995b319097153044080";
    const YB: &str = "848b0779ff415f0af4ea14df9dd1d3c29ac41d836c7808896c4eba19c51ac40a";

    /// Appendix B.1.1 to B.1.5.
    #[test]
    fn the_draft_s_exchange() {
        let ci = b"\x0bA_initiator\x0bB_responder";
        let sid: [u8; 16] = hex(SID);
        let g = generator(b"Password", ci, &sid);
        let point = "d04bf6d41f6a289632a2e929fa29bebd51092512a7829fdde7d314b62f05a73f";
        assert_eq!(*g, hex(point));
        let a = Share::with(Zeroizing::new(hex(YA)), &g);
        let point = "1d13c89278cdadd826f6d8d7f887701430f8380ddc17611cdd6dc989ce0c9f32";
        assert_eq!(a.point, hex(point));
        let b = Share::with(Zeroizing::new(hex(YB)), &g);
        let point = "248cccf6d5cdc3646f0ad593f9e6cef4e69d4945f8372e623512ecea32185623";
        assert_eq!(b.point, hex(point));
        let said = transcript(&a.point, b"ADa", &b.point, b"ADb");
        let isk: [u8; 64] = hex(concat!(
            "6e19b875f7a561d6b3ca3dbb9ef42ac55de3e717881018204b8922b4d5e53bb2",
            "aa82c300bea7b65d2b671da71922ddf6472301b79bc270adfa8bf413285f2263"
        ));
        let (ya, yb) = (a.point, b.point);
        assert_eq!(*a.isk(&yb, &sid, &said).expect("a real point"), isk);
        assert_eq!(*b.isk(&ya, &sid, &said).expect("a real point"), isk);
    }

    /// Appendix B.1.10: points of low order, and the same with bit 255 set.
    #[test]
    fn the_draft_s_low_order_points() {
        let scalar = "af46e36bf0527c9d3b16154b82465edd62144c0ac1fc5a18506a2244ba449aff";
        let cases = [
            (
                "0000000000000000000000000000000000000000000000000000000000000000",
                None,
            ),
            (
                "0100000000000000000000000000000000000000000000000000000000000000",
                None,
            ),
            (
                "ecffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
                None,
            ),
            (
                "e0eb7a7c3b41b8ae1656e3faf19fc46ada098deb9c32b1fd866205165f49b800",
                None,
            ),
            (
                "5f9c95bca3508c24b1d0b1559c83ef5b04445cc4581c8e86d8224eddd09f1157",
                None,
            ),
            (
                "edffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
                None,
            ),
            (
                "daffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
                Some("d8e2c776bbacd510d09fd9278b7edcd25fc5ae9adfba3b6e040e8d3b71b21806"),
            ),
            (
                "eeffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
                None,
            ),
            (
                "dbffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
                Some("c85c655ebe8be44ba9c0ffde69f2fe10194458d137f09bbff725ce58803cdb38"),
            ),
            (
                "d9ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff",
                Some("db64dafa9b8fdd136914e61461935fe92aa372cb056314e1231bc4ec12417456"),
            ),
            (
                "cdeb7a7c3b41b8ae1656e3faf19fc46ada098deb9c32b1fd866205165f49b880",
                Some("e062dcd5376d58297be2618c7498f55baa07d7e03184e8aada20bca28888bf7a"),
            ),
            (
                "4c9c95bca3508c24b1d0b1559c83ef5b04445cc4581c8e86d8224eddd09f11d7",
                Some("993c6ad11c4c29da9a56f7691fd0ff8d732e49de6250b6c2e80003ff4629a175"),
            ),
        ];
        for (point, result) in cases {
            let point: Key32 = hex(point);
            let share = Share::with(Zeroizing::new(hex(scalar)), &point);
            assert_eq!(share.point, result.map_or([0; 32], hex), "{point:02x?}");
            assert_eq!(share.isk(&point, b"", b"").is_some(), result.is_some());
        }
    }

    /// The field against known answers at its edges.
    #[test]
    fn the_field_reduces_and_inverts() {
        let p_plus = |n: u8| {
            let mut bytes = power(0xED, 0x7F);
            bytes[0] += n;
            Fe::from_bytes(&bytes)
        };
        let small = |n: u8| {
            let mut bytes = [0; 32];
            bytes[0] = n;
            bytes
        };
        for n in 0..19 {
            assert_eq!(p_plus(n).to_bytes(), small(n));
        }
        let minus_one = Fe::ONE.negated();
        assert_eq!(minus_one.to_bytes(), power(0xEC, 0x7F));
        assert_eq!(minus_one.times(minus_one).to_bytes(), small(1));
        assert_eq!(minus_one.plus(Fe::ONE).to_bytes(), small(0));
        assert_eq!(minus_one.to_the(&IS_SQUARE).to_bytes(), small(1));
        let two = Fe::ONE.plus(Fe::ONE);
        assert_eq!(two.to_the(&IS_SQUARE).to_bytes(), minus_one.to_bytes());
        let mut x = Fe::from_bytes(&power(0x5A, 0x31));
        for _ in 0..200 {
            assert_eq!(x.times(x.to_the(&INVERT)).to_bytes(), small(1));
            x = x.times(x).plus(minus_one);
        }
    }
}
