//! Strongly-typed UUID newtypes (`JarId` and `PlayerId`).

use crate::error::CoreError;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

fn parse_uuid_u128(input: &str) -> Option<u128> {
    let bytes = input.as_bytes();
    if bytes.len() != 36 {
        return None;
    }
    let mut value: u128 = 0;
    for (idx, &b) in bytes.iter().enumerate() {
        if matches!(idx, 8 | 13 | 18 | 23) {
            if b != b'-' {
                return None;
            }
            continue;
        }
        let nibble = match b {
            b'0'..=b'9' => u128::from(b - b'0'),
            b'a'..=b'f' => u128::from(b - b'a' + 10),
            b'A'..=b'F' => u128::from(b - b'A' + 10),
            _ => return None,
        };
        value = (value << 4) | nibble;
    }
    Some(value)
}

fn format_uuid_u128(value: u128, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    let g1 = ((value >> 96) & 0xffff_ffff) as u32;
    let g2 = ((value >> 80) & 0xffff) as u16;
    let g3 = ((value >> 64) & 0xffff) as u16;
    let g4 = ((value >> 48) & 0xffff) as u16;
    let g5 = (value & 0xffff_ffff_ffff) as u64;
    write!(f, "{g1:08x}-{g2:04x}-{g3:04x}-{g4:04x}-{g5:012x}")
}

const fn random_v4_u128(bytes: [u8; 16]) -> u128 {
    let [b0, b1, b2, b3, b4, b5, b6, b7, b8, b9, b10, b11, b12, b13, b14, b15] = bytes;
    let v4_b6 = (b6 & 0x0f) | 0x40;
    let var_b8 = (b8 & 0x3f) | 0x80;
    u128::from_be_bytes([
        b0, b1, b2, b3, b4, b5, v4_b6, b7, var_b8, b9, b10, b11, b12, b13, b14, b15,
    ])
}

macro_rules! define_uuid_newtype {
    (
        $(#[$meta:meta])*
        pub struct $name:ident;
    ) => {
        $(#[$meta])*
        #[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
        pub struct $name(u128);

        impl $name {
            /// Parses a canonical 8-4-4-4-12 UUID string (case-insensitive).
            ///
            /// Java: `UUID.fromString` (canonical format).
            #[must_use]
            pub fn parse(input: &str) -> Option<Self> {
                parse_uuid_u128(input).map(Self)
            }

            /// Builds a version-4 RFC 4122 UUID from 16 random bytes.
            ///
            /// Sets the version nibble to `4` and variant bits to `10xx`, matching `UUID.randomUUID`.
            ///
            /// Java: `UUID.randomUUID`.
            #[must_use]
            pub const fn from_random_bytes(bytes: [u8; 16]) -> Self {
                Self(random_v4_u128(bytes))
            }

            /// Constructs an id directly from a raw `u128` value.
            #[must_use]
            pub const fn from_u128(value: u128) -> Self {
                Self(value)
            }

            /// Returns the underlying 128-bit unsigned value.
            #[must_use]
            pub const fn as_u128(self) -> u128 {
                self.0
            }

            /// Returns the 16 big-endian bytes of this UUID.
            #[must_use]
            pub const fn to_be_bytes(self) -> [u8; 16] {
                self.0.to_be_bytes()
            }

            /// Constructs an id from signed Java `mostSigBits` and `leastSigBits`.
            ///
            /// Java: `new UUID(long mostSigBits, long leastSigBits)`.
            #[must_use]
            pub const fn from_most_least(most: i64, least: i64) -> Self {
                let hi = (most as u64) as u128;
                let lo = (least as u64) as u128;
                Self((hi << 64) | lo)
            }

            /// Returns the most significant 64 bits as signed `i64`.
            ///
            /// Java: `UUID.getMostSignificantBits`.
            #[must_use]
            pub const fn most_sig_bits(self) -> i64 {
                ((self.0 >> 64) as u64) as i64
            }

            /// Returns the least significant 64 bits as signed `i64`.
            ///
            /// Java: `UUID.getLeastSignificantBits`.
            #[must_use]
            pub const fn least_sig_bits(self) -> i64 {
                (self.0 as u64) as i64
            }

            /// Compares two ids in canonical lowercase UUID string order (`UUID.toString()`).
            ///
            /// Because hexadecimal digits `'0'..'9' < 'a'..'f'` are monotonically ordered by nibble
            /// value and hyphens appear at fixed positions, big-endian `u128` comparison is identical
            /// to canonical string comparison.
            ///
            /// Java: `Comparator.comparing(UUID::toString)`.
            #[must_use]
            pub fn cmp_by_string(&self, other: &Self) -> Ordering {
                self.0.cmp(&other.0)
            }
        }

        impl Ord for $name {
            fn cmp(&self, other: &Self) -> Ordering {
                self.cmp_by_string(other)
            }
        }

        impl PartialOrd for $name {
            fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
                Some(self.cmp(other))
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                format_uuid_u128(self.0, f)
            }
        }

        impl FromStr for $name {
            type Err = CoreError;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Self::parse(s).ok_or_else(|| {
                    CoreError::InvalidArgument(format!("Invalid UUID string: {s}"))
                })
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.collect_str(self)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let s = String::deserialize(deserializer)?;
                Self::parse(&s)
                    .ok_or_else(|| serde::de::Error::custom(format!("invalid UUID: {s}")))
            }
        }
    };
}

define_uuid_newtype! {
    /// Persistent identifier for a jar (`java.util.UUID`).
    ///
    /// Java: `java.util.UUID` (jar id).
    pub struct JarId;
}

define_uuid_newtype! {
    /// Identifier for a Minecraft player (`java.util.UUID`).
    ///
    /// Java: `java.util.UUID` (player id).
    pub struct PlayerId;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_display_and_case_insensitivity() {
        let lower = "5b0c2d0e-6a51-4f0b-9c3e-2f6a1d7e8b90";
        let upper = "5B0C2D0E-6A51-4F0B-9C3E-2F6A1D7E8B90";
        let a = JarId::parse(lower).unwrap();
        let b = JarId::parse(upper).unwrap();
        assert_eq!(a, b);
        assert_eq!(a.to_string(), lower);

        let p = PlayerId::parse(upper).unwrap();
        assert_eq!(p.to_string(), lower);

        assert!(JarId::parse("").is_none());
        assert!(JarId::parse("5b0c2d0e6a514f0b9c3e2f6a1d7e8b90").is_none());
        assert!(JarId::parse("5b0c2d0e-6a51-4f0b-9c3e-2f6a1d7e8b9g").is_none());
        assert!(JarId::parse("5b0c2d0e-6a51-4f0b-9c3e-2f6a1d7e8b900").is_none());
        assert!(JarId::parse("5b0c2d0e_6a51-4f0b-9c3e-2f6a1d7e8b90").is_none());
    }

    #[test]
    fn from_random_bytes_sets_v4_and_variant() {
        let zeros = JarId::from_random_bytes([0u8; 16]);
        let bytes = zeros.to_be_bytes();
        assert_eq!(bytes[6] >> 4, 4);
        assert_eq!(bytes[8] >> 6, 0b10);
        assert_eq!(zeros.to_string(), "00000000-0000-4000-8000-000000000000");

        let ones = PlayerId::from_random_bytes([0xffu8; 16]);
        let bytes = ones.to_be_bytes();
        assert_eq!(bytes[6] >> 4, 4);
        assert_eq!(bytes[8] >> 6, 0b10);
        assert_eq!(ones.to_string(), "ffffffff-ffff-4fff-bfff-ffffffffffff");
    }

    #[test]
    fn most_least_bits_and_u128_round_trip() {
        let id = JarId::parse("9a1e7c44-3d2b-4c7e-8f10-b6d5a4c3e2f1").unwrap();
        let rebuilt = JarId::from_most_least(id.most_sig_bits(), id.least_sig_bits());
        assert_eq!(rebuilt, id);
        assert_eq!(JarId::from_u128(id.as_u128()), id);
        assert!(id.most_sig_bits() < 0); // high bit 0x9... is set
        assert!(id.least_sig_bits() < 0); // high bit 0x8... is set
    }

    #[test]
    fn ord_matches_canonical_string_order() {
        let samples = [
            "00000000-0000-0000-0000-000000000000",
            "0f8fad5b-d9cb-469f-a165-70867728950e",
            "5b0c2d0e-6a51-4f0b-9c3e-2f6a1d7e8b90",
            "7fffffff-ffff-4fff-bfff-ffffffffffff",
            "80000000-0000-4000-8000-000000000000",
            "9a1e7c44-3d2b-4c7e-8f10-b6d5a4c3e2f1",
            "ffffffff-ffff-ffff-ffff-ffffffffffff",
        ];
        let ids: Vec<JarId> = samples.iter().map(|s| JarId::parse(s).unwrap()).collect();
        for a in &ids {
            for b in &ids {
                assert_eq!(a.cmp(b), a.to_string().cmp(&b.to_string()));
                assert_eq!(a.cmp_by_string(b), a.to_string().cmp(&b.to_string()));
            }
        }
    }

    #[test]
    fn serde_round_trip_as_canonical_string() {
        let id = JarId::parse("5b0c2d0e-6a51-4f0b-9c3e-2f6a1d7e8b90").unwrap();
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(json, "\"5b0c2d0e-6a51-4f0b-9c3e-2f6a1d7e8b90\"");
        let back: JarId = serde_json::from_str(&json).unwrap();
        assert_eq!(back, id);
        assert!(serde_json::from_str::<JarId>("\"not-a-uuid\"").is_err());
    }
}
