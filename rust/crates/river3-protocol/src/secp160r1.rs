//! SEC 2 secp160r1 ECDH for River 3's BLE handshake.
//! Scalar multiplication is variable-time.

#![forbid(unsafe_code)]

pub use crate::ble_crypto::CryptoError;

// Limbs are little-endian. The field has 160 bits and its group order has 161.
type Scalar = [u32; 6];

const P: Field = Field([0x7fff_ffff, u32::MAX, u32::MAX, u32::MAX, u32::MAX]);
const A: Field = Field([0x7fff_fffc, u32::MAX, u32::MAX, u32::MAX, u32::MAX]);
const B: Field = Field([
    0xc565_fa45,
    0x81d4_d4ad,
    0x65ac_f89f,
    0x54bd_7a8b,
    0x1c97_befc,
]);
const N: Scalar = [0xca75_2257, 0xf927_aed3, 0x0001_f4c8, 0, 0, 1];
const GENERATOR: Affine = Affine {
    x: Field([
        0x13cb_fc82,
        0x68c3_8bb9,
        0x4664_6989,
        0x8ef5_7328,
        0x4a96_b568,
    ]),
    y: Field([
        0x7ac5_fb32,
        0x0423_5137,
        0x59dc_c912,
        0x3168_947d,
        0x23a6_2855,
    ]),
};

// 2^160 == 2^31 + 1 (mod P).
const FOLD: u64 = 0x8000_0001;

#[derive(Clone, Copy, Eq, PartialEq)]
struct Field([u32; 5]);

fn less_than<const LEN: usize>(left: &[u32; LEN], right: &[u32; LEN]) -> bool {
    left.iter().rev().cmp(right.iter().rev()).is_lt()
}

fn subtract_limbs(left: [u32; 5], right: [u32; 5]) -> ([u32; 5], bool) {
    let mut result = [0; 5];
    let mut borrow = false;
    for (slot, (left, right)) in result.iter_mut().zip(left.into_iter().zip(right)) {
        let (difference, first_borrow) = left.overflowing_sub(right);
        let (difference, second_borrow) = difference.overflowing_sub(u32::from(borrow));
        *slot = difference;
        borrow = first_borrow || second_borrow;
    }
    (result, borrow)
}

impl Field {
    const ZERO: Self = Self([0; 5]);
    const ONE: Self = Self([1, 0, 0, 0, 0]);

    fn from_bytes(bytes: &[u8; 20]) -> Self {
        let mut limbs = [0; 5];
        for (limb, chunk) in limbs.iter_mut().rev().zip(bytes.chunks_exact(4)) {
            *limb = u32::from_be_bytes(chunk.try_into().expect("four-byte limb"));
        }
        Self(limbs)
    }

    fn to_bytes(self) -> [u8; 20] {
        let mut bytes = [0; 20];
        for (limb, chunk) in self.0.iter().rev().zip(bytes.chunks_exact_mut(4)) {
            chunk.copy_from_slice(&limb.to_be_bytes());
        }
        bytes
    }

    fn reduce(mut low: [u32; 5], mut high: u64) -> Self {
        // The first fold supplies at most a 32-bit carry. Subsequent folds
        // only need to propagate a possible single carry out of the field.
        while high != 0 {
            let mut carry = high * FOLD;
            for limb in &mut low {
                carry += u64::from(*limb);
                *limb = carry as u32;
                carry >>= 32;
            }
            high = carry;
        }
        let (difference, borrow) = subtract_limbs(low, P.0);
        if borrow {
            Self(low)
        } else {
            Self(difference)
        }
    }

    fn add(self, right: Self) -> Self {
        let mut low = [0; 5];
        let mut carry = 0;
        for (slot, (left, right)) in low.iter_mut().zip(self.0.into_iter().zip(right.0)) {
            carry += u64::from(left) + u64::from(right);
            *slot = carry as u32;
            carry >>= 32;
        }
        Self::reduce(low, carry)
    }

    fn sub(self, right: Self) -> Self {
        let (mut result, borrow) = subtract_limbs(self.0, right.0);
        if borrow {
            // The wrapped difference exceeds the desired result by 2^160 - P.
            result = subtract_limbs(result, [FOLD as u32, 0, 0, 0, 0]).0;
        }
        Self(result)
    }

    fn mul(self, right: Self) -> Self {
        let mut product = [0u32; 10];
        for (i, left) in self.0.into_iter().enumerate() {
            let mut carry = 0u64;
            for (j, right) in right.0.into_iter().enumerate() {
                // A product plus two 32-bit words fits exactly in 64 bits.
                carry += u64::from(left) * u64::from(right) + u64::from(product[i + j]);
                product[i + j] = carry as u32;
                carry >>= 32;
            }
            product[i + 5] = carry as u32;
        }

        let mut low = [0; 5];
        let mut carry = 0u64;
        for (i, limb) in low.iter_mut().enumerate() {
            carry += u64::from(product[i]) + u64::from(product[i + 5]) * FOLD;
            *limb = carry as u32;
            carry >>= 32;
        }
        Self::reduce(low, carry)
    }

    fn double(self) -> Self {
        self.add(self)
    }

    fn square(self) -> Self {
        self.mul(self)
    }

    fn invert(self) -> Self {
        // Fermat's little theorem, with the fixed exponent P - 2.
        let exponent = [0x7fff_fffd, u32::MAX, u32::MAX, u32::MAX, u32::MAX];
        let mut inverse = Self::ONE;
        for word in exponent.into_iter().rev() {
            for bit in (0..32).rev() {
                inverse = inverse.square();
                if word & (1 << bit) != 0 {
                    inverse = inverse.mul(self);
                }
            }
        }
        inverse
    }
}

#[derive(Clone, Copy)]
struct Affine {
    x: Field,
    y: Field,
}

impl Affine {
    fn is_on_curve(self) -> bool {
        less_than(&self.x.0, &P.0)
            && less_than(&self.y.0, &P.0)
            && self.y.square() == self.x.square().add(A).mul(self.x).add(B)
    }

    fn multiply(self, scalar: &Scalar) -> Option<Self> {
        let mut result = Jacobian::INFINITY;
        for word in scalar.iter().rev() {
            for bit in (0..32).rev() {
                result = result.double();
                if word & (1 << bit) != 0 {
                    result = result.add_affine(self);
                }
            }
        }
        result.to_affine()
    }
}

// x = X/Z² and y = Y/Z³. One inversion converts the final result.
#[derive(Clone, Copy)]
struct Jacobian {
    x: Field,
    y: Field,
    z: Field,
}

impl Jacobian {
    const INFINITY: Self = Self {
        x: Field::ZERO,
        y: Field::ONE,
        z: Field::ZERO,
    };

    fn double(self) -> Self {
        if self.z == Field::ZERO || self.y == Field::ZERO {
            return Self::INFINITY;
        }

        // For A = -3, the slope numerator factors as 3(X - Z²)(X + Z²).
        let z2 = self.z.square();
        let product = self.x.sub(z2).mul(self.x.add(z2));
        let slope = product.double().add(product);
        let y2 = self.y.square();
        let side = self.x.mul(y2).double().double();
        let x = slope.square().sub(side.double());
        let y = slope
            .mul(side.sub(x))
            .sub(y2.square().double().double().double());
        let z = self.y.mul(self.z).double();
        Self { x, y, z }
    }

    fn add_affine(self, other: Affine) -> Self {
        if self.z == Field::ZERO {
            return Self {
                x: other.x,
                y: other.y,
                z: Field::ONE,
            };
        }

        let z2 = self.z.square();
        let dx = other.x.mul(z2).sub(self.x);
        let dy = other.y.mul(z2).mul(self.z).sub(self.y);
        if dx == Field::ZERO {
            return if dy == Field::ZERO {
                self.double()
            } else {
                Self::INFINITY
            };
        }

        let dx2 = dx.square();
        let dx3 = dx2.mul(dx);
        let side = self.x.mul(dx2);
        let x = dy.square().sub(dx3).sub(side.double());
        let y = dy.mul(side.sub(x)).sub(self.y.mul(dx3));
        let z = self.z.mul(dx);
        Self { x, y, z }
    }

    fn to_affine(self) -> Option<Affine> {
        if self.z == Field::ZERO {
            return None;
        }
        let inverse = self.z.invert();
        let inverse2 = inverse.square();
        Some(Affine {
            x: self.x.mul(inverse2),
            y: self.y.mul(inverse2).mul(inverse),
        })
    }
}

pub struct KeyPair {
    private: Scalar,
    public: [u8; 40],
}

impl KeyPair {
    pub fn generate() -> Result<Self, CryptoError> {
        loop {
            let mut bytes = [0; 20];
            getrandom::getrandom(&mut bytes).map_err(|_| CryptoError::Random)?;
            if bytes != [0; 20] {
                return Self::from_private_bytes(&bytes);
            }
        }
    }

    pub fn from_private_bytes(bytes: &[u8; 20]) -> Result<Self, CryptoError> {
        let mut private = [0; 6];
        private[..5].copy_from_slice(&Field::from_bytes(bytes).0);
        if private == [0; 6] || !less_than(&private, &N) {
            return Err(CryptoError::InvalidPrivateKey);
        }
        let point = GENERATOR
            .multiply(&private)
            .ok_or(CryptoError::PointAtInfinity)?;
        let mut public = [0; 40];
        public[..20].copy_from_slice(&point.x.to_bytes());
        public[20..].copy_from_slice(&point.y.to_bytes());
        Ok(Self { private, public })
    }

    pub fn public_bytes(&self) -> &[u8; 40] {
        &self.public
    }

    pub fn shared_secret(&self, peer_pub: &[u8]) -> Result<[u8; 20], CryptoError> {
        let peer: &[u8; 40] = peer_pub
            .try_into()
            .map_err(|_| CryptoError::InvalidPublicKey)?;
        let (x, y) = peer.split_at(20);
        let peer = Affine {
            x: Field::from_bytes(x.try_into().expect("20-byte X coordinate")),
            y: Field::from_bytes(y.try_into().expect("20-byte Y coordinate")),
        };
        if !peer.is_on_curve() {
            return Err(CryptoError::InvalidPublicKey);
        }
        let point = peer
            .multiply(&self.private)
            .ok_or(CryptoError::PointAtInfinity)?;
        Ok(point.x.to_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keypair(scalar: u8) -> KeyPair {
        let mut bytes = [0; 20];
        bytes[19] = scalar;
        KeyPair::from_private_bytes(&bytes).unwrap()
    }

    #[test]
    fn generator_is_on_curve_and_has_the_specified_order() {
        assert!(GENERATOR.is_on_curve());
        assert!(GENERATOR.multiply(&N).is_none());
    }

    #[test]
    fn key_agreement_is_commutative() {
        let a = keypair(37);
        let b = keypair(111);
        assert_eq!(
            a.shared_secret(b.public_bytes()).unwrap(),
            b.shared_secret(a.public_bytes()).unwrap()
        );
    }

    #[test]
    fn rejects_off_curve_and_out_of_range_coordinates() {
        let key = keypair(1);
        assert!(key.shared_secret(&[0; 40]).is_err());
        assert!(key.shared_secret(&[0; 39]).is_err());
        let mut peer = *key.public_bytes();
        peer[..20].copy_from_slice(&P.to_bytes());
        assert!(key.shared_secret(&peer).is_err());
    }
}
