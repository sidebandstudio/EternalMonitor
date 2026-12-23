import CryptoKit
import Foundation

// CPace, how a short typed code becomes a full-size key, after
// `proto/src/v3/cpace.rs`: suite `CPACE-X25519-SHA512` of
// `draft-irtf-cfrg-cpace-21`. The iPad is the initiator.
//
// X25519 comes from CryptoKit, with the code's point where a key agreement
// has the other side's key. The map to that point (Elligator 2) needs the
// field's arithmetic, which is here. All of it takes the same time for every
// code.

/// An element of GF(2^255 - 19), in five limbs of 51 bits. Every operation
/// leaves them below 2^52.
struct FieldElement {
    private var limbs: SIMD8<UInt64>

    static let one = FieldElement(1)
    /// The curve's `A`.
    static let a = FieldElement(486_662)
    private static let low51: UInt64 = 1 << 51 - 1
    /// (2^255 - 19) - 2, little-endian: this power is the inverse.
    static let invert = power(0xEB, 0x7F)
    /// ((2^255 - 19) - 1) / 2: this power is 1 for a square and -1 for any other.
    static let isSquare = power(0xF6, 0x3F)

    static func power(_ first: UInt8, _ last: UInt8) -> [UInt8] {
        [first] + [UInt8](repeating: 0xFF, count: 30) + [last]
    }

    private init(_ small: UInt64) {
        limbs = SIMD8(repeating: 0)
        limbs[0] = small
    }

    /// 32 bytes. Bit 255 is ignored, as X25519 does.
    init(_ bytes: [UInt8]) {
        self.init(0)
        for (i, (at, shift)) in [(0, 0), (6, 3), (12, 6), (19, 1), (24, 12)].enumerated() {
            limbs[i] = (le64(bytes, at) >> shift) & Self.low51
        }
    }

    var bytes: [UInt8] {
        var l = carried().limbs
        // Whether it is 2^255 - 19 or more, which is taken off once.
        var over = (l[0] + 19) >> 51
        for i in 1..<5 { over = (l[i] + over) >> 51 }
        l[0] += 19 * over
        for i in 0..<4 {
            l[i + 1] += l[i] >> 51
            l[i] &= Self.low51
        }
        l[4] &= Self.low51
        var out: [UInt8] = []
        appendLE(&out, l[0] | l[1] << 51)
        appendLE(&out, l[1] >> 13 | l[2] << 38)
        appendLE(&out, l[2] >> 26 | l[3] << 25)
        appendLE(&out, l[3] >> 39 | l[4] << 12)
        return out
    }

    private func carried() -> FieldElement {
        var out = self
        let top = out.limbs[4] >> 51
        out.limbs[4] &= Self.low51
        out.limbs[0] += 19 * top
        for i in 0..<4 {
            out.limbs[i + 1] += out.limbs[i] >> 51
            out.limbs[i] &= Self.low51
        }
        return out
    }

    static func + (a: FieldElement, b: FieldElement) -> FieldElement {
        var out = a
        out.limbs &+= b.limbs
        return out.carried()
    }

    static prefix func - (a: FieldElement) -> FieldElement {
        // 16 times the prime, less the limbs.
        var out = FieldElement((low51 - 18) << 4)
        for i in 1..<5 { out.limbs[i] = low51 << 4 }
        out.limbs &-= a.limbs
        return out.carried()
    }

    static func * (a: FieldElement, b: FieldElement) -> FieldElement {
        var out = FieldElement(0)
        var carry: UInt64 = 0
        for k in 0..<5 {
            var high: UInt64 = 0, low = carry
            for i in 0..<5 {
                // 2^255 is 19.
                let other = i > k ? 19 * b.limbs[k + 5 - i] : b.limbs[k - i]
                let product = a.limbs[i].multipliedFullWidth(by: other)
                let sum = low.addingReportingOverflow(product.low)
                low = sum.partialValue
                high += product.high + (sum.overflow ? 1 : 0)
            }
            out.limbs[k] = low & low51
            carry = high << 13 | low >> 51
        }
        out.limbs[0] += 19 * carry
        out.limbs[1] += out.limbs[0] >> 51
        out.limbs[0] &= low51
        return out
    }

    /// To a fixed, public `exponent`.
    func toThe(_ exponent: [UInt8]) -> FieldElement {
        var out = Self.one
        for bit in (0..<255).reversed() {
            out = out * out
            if exponent[bit / 8] >> (bit % 8) & 1 == 1 { out = out * self }
        }
        return out
    }

    /// `a` for 0 and `b` for 1, in the same time.
    static func select(_ a: FieldElement, _ b: FieldElement, _ choice: UInt64) -> FieldElement {
        var out = a
        out.limbs ^= (a.limbs ^ b.limbs) & SIMD8(repeating: 0 &- choice)
        return out
    }

    /// The curve point's u-coordinate for a field element (Elligator 2, with
    /// the non-square 2).
    static func elligator2(_ r: [UInt8]) -> [UInt8] {
        let r = FieldElement(r)
        let square = r * r
        let v = -a * (one + square + square).toThe(invert)
        // v^3 + A v^2 + v
        let y2 = v * (v * (v + a) + one)
        // 1 or -1, whose first bytes are 1 and 0xEC.
        let isSquare = UInt64(y2.toThe(isSquare).bytes[0] & 1)
        return select(-(v + a), v, isSquare).bytes
    }
}

enum CPace {
    private static let dsi = Array("CPace255".utf8)
    private static let dsiISK = Array("CPace255_ISK".utf8)
    /// SHA-512's input block.
    private static let hashBlock = 128

    /// The point for a code `prs`, the ids `ci` and the session `sid`.
    static func generator(prs: [UInt8], ci: [UInt8], sid: [UInt8]) -> [UInt8] {
        // The code's block is the same length for every code.
        let padding = max(0, hashBlock - 1 - V3.lvCat([prs]).count - V3.lvCat([dsi]).count)
        var text = V3.lvCat([dsi, prs, [UInt8](repeating: 0, count: padding), ci, sid])
        defer { wipe(&text) }
        return FieldElement.elligator2(Array(SHA512.hash(data: text).prefix(32)))
    }

    /// What both sides said, in order: each one's point and what it adds.
    static func transcript(ya: [UInt8], ada: [UInt8], yb: [UInt8], adb: [UInt8]) -> [UInt8] {
        V3.lvCat([ya, ada, yb, adb])
    }

    /// One side's part of an exchange.
    struct Share {
        private let secret: Curve25519.KeyAgreement.PrivateKey
        /// `Y`, for the other side.
        let point: [UInt8]

        /// `secret` is 32 random bytes.
        init(generator: [UInt8], secret: [UInt8]) throws {
            self.secret = try Curve25519.KeyAgreement.PrivateKey(rawRepresentation: secret)
            guard let point = Self.multiply(self.secret, generator) else { throw V3Error.handshake }
            self.point = point.withUnsafeBytes { Array($0) }
        }

        /// The key, the same on both sides if they had the same code, ids,
        /// session and `transcript`. Nil for a point that has no part in a
        /// real exchange.
        func isk(theirs: [UInt8], sid: [UInt8], transcript: [UInt8]) -> SecretBytes? {
            guard let k = Self.multiply(secret, theirs) else { return nil }
            // `lvCat([dsiISK, sid, k]) + transcript`, with no copy of `k`.
            var hash = SHA512()
            hash.update(data: V3.lvCat([dsiISK, sid]) + [32])
            k.withUnsafeBytes { hash.update(bufferPointer: $0) }
            hash.update(data: transcript)
            return SecretBytes(copying: hash.finalize())
        }

        /// X25519, nil if the result is zero.
        private static func multiply(_ secret: Curve25519.KeyAgreement.PrivateKey, _ point: [UInt8]) -> SecretBytes? {
            guard let theirs = try? Curve25519.KeyAgreement.PublicKey(rawRepresentation: point),
                  let result = try? secret.sharedSecretFromKeyAgreement(with: theirs)
            else { return nil }
            let bytes = result.withUnsafeBytes { SecretBytes(copying: $0) }
            return bytes.constantTimeEquals(SecretBytes(copying: [UInt8](repeating: 0, count: 32))) ? nil : bytes
        }
    }
}
