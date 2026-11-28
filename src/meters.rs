//! Meter packets (`MS`) the device streams over UDP to the port announced in
//! the UM packet, about 40 per second per block while subscribed.
//!
//! Layout (little-endian), as captured from a Revelator io24:
//!
//! ```text
//! "UC\0\x01" | size u16 | "MS" | from u16 | to u16 | block name [4]
//! | 0u16 | count u16 | count × u16 value
//! | sections u8 | sections × (kind u8, sub u8, start u16, count u16)
//! ```
//!
//! Blocks seen: `levl` (signal levels, linear amplitude 0..=65535) and
//! `redu` (gain reduction, 65535 = none). For `levl` on the io24 the
//! sections are: kind 0 line inputs (mic 1, mic 2 pre-fader, then the same
//! post-fader), kind 1 returns (Playback, Virtual A, Virtual B; L/R each),
//! kind 4 aux (Stream Mix A, B; L/R each), kind 7 main (L/R).

use std::io::{Error, ErrorKind};

/// Section kinds in a `levl` block.
pub const KIND_LINE: u8 = 0;
pub const KIND_RETURN: u8 = 1;
pub const KIND_AUX: u8 = 4;
pub const KIND_MAIN: u8 = 7;

#[derive(Debug, Clone, PartialEq)]
pub struct MeterSection {
    pub kind: u8,
    pub sub: u8,
    pub start: u16,
    pub count: u16,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MeterBlock {
    /// Address of the device that sent it.
    pub from: u16,
    /// `levl`, `redu`, ...
    pub name: [u8; 4],
    pub values: Vec<u16>,
    pub sections: Vec<MeterSection>,
}

impl MeterBlock {
    /// The values of the first section of `kind`.
    pub fn section(&self, kind: u8) -> Option<&[u16]> {
        let s = self.sections.iter().find(|s| s.kind == kind)?;
        let start = s.start as usize;
        self.values.get(start..start + s.count as usize)
    }
}

/// Linear meter value to dBFS (0 → -inf).
pub fn to_dbfs(v: u16) -> f32 {
    20.0 * (v as f32 / u16::MAX as f32).log10()
}

fn bad(what: &str) -> Error {
    Error::new(ErrorKind::InvalidData, format!("MS packet: {what}"))
}

/// Parse one UDP datagram. Datagrams that are not `MS` packets are an error.
pub fn parse_meter_packet(b: &[u8]) -> std::io::Result<MeterBlock> {
    let u16_at = |i: usize| -> std::io::Result<u16> {
        b.get(i..i + 2)
            .map(|s| u16::from_le_bytes([s[0], s[1]]))
            .ok_or_else(|| bad("truncated"))
    };
    if b.len() < 20 || &b[0..4] != b"UC\x00\x01" {
        return Err(bad("no UC header"));
    }
    if &b[6..8] != b"MS" {
        return Err(bad("not an MS packet"));
    }
    let from = u16_at(8)?;
    let name = [b[12], b[13], b[14], b[15]];
    let count = u16_at(18)? as usize;
    let values = (0..count)
        .map(|i| u16_at(20 + 2 * i))
        .collect::<std::io::Result<Vec<_>>>()?;

    let mut i = 20 + 2 * count;
    let n_sections = *b.get(i).ok_or_else(|| bad("missing section table"))? as usize;
    i += 1;
    let mut sections = Vec::with_capacity(n_sections);
    for _ in 0..n_sections {
        let e = b
            .get(i..i + 6)
            .ok_or_else(|| bad("truncated section table"))?;
        let s = MeterSection {
            kind: e[0],
            sub: e[1],
            start: u16::from_le_bytes([e[2], e[3]]),
            count: u16::from_le_bytes([e[4], e[5]]),
        };
        if s.start as usize + s.count as usize > values.len() {
            return Err(bad("section out of range"));
        }
        sections.push(s);
        i += 6;
    }
    Ok(MeterBlock {
        from,
        name,
        values,
        sections,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unhex(s: &str) -> Vec<u8> {
        let s: String = s.split_whitespace().collect();
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    // Captured from a Revelator io24 with music playing (2026-11-28).
    const LEVL: &str = "55 43 00 01 47 00 4d 53 67 00 49 28 6c 65 76 6c 00 00 10 00
        05 00 04 00 00 00 00 00 e9 70 f3 6e 00 00 00 00 00 00 00 00 05 00 05 00 05 00 05 00
        7e 6c 9b 6a 04 00 00 00 00 04 00 01 00 04 00 06 00 04 00 0a 00 04 00 07 00 0e 00 02 00";
    const REDU: &str = "55 43 00 01 5f 00 4d 53 67 00 49 28 72 65 64 75 00 00 16 00
        ff ff ff ff ff ff ff ff ff ff ff ff ff ff ff ff ff ff ff ff ff ff ff ff ff ff ff ff
        ff ff ff ff f9 ff f9 ff f9 ff f9 ff ff ff ff ff
        06 00 01 00 00 04 00 00 02 04 00 04 00 00 04 08 00 04 00 00 00 0c 00 04 00 04 00 10
        00 04 00 07 00 14 00 02 00";

    #[test]
    fn parses_levels() {
        let m = parse_meter_packet(&unhex(LEVL)).unwrap();
        assert_eq!(&m.name, b"levl");
        assert_eq!(m.from, 0x67);
        assert_eq!(m.values.len(), 16);
        assert_eq!(m.section(KIND_LINE).unwrap(), &[5, 4, 0, 0]);
        assert_eq!(m.section(KIND_RETURN).unwrap()[..2], [28905, 28403]);
        assert_eq!(m.section(KIND_AUX).unwrap(), &[5, 5, 5, 5]);
        assert_eq!(m.section(KIND_MAIN).unwrap(), &[27774, 27291]);
    }

    #[test]
    fn parses_gain_reduction() {
        let m = parse_meter_packet(&unhex(REDU)).unwrap();
        assert_eq!(&m.name, b"redu");
        assert_eq!(m.values.len(), 22);
        assert_eq!(m.sections.len(), 6);
        let total: u16 = m.sections.iter().map(|s| s.count).sum();
        assert_eq!(total, 22);
        assert_eq!(m.sections[0].sub, 1);
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse_meter_packet(b"hello").is_err());
        let mut b = unhex(LEVL);
        b.truncate(30);
        assert!(parse_meter_packet(&b).is_err());
    }

    #[test]
    fn dbfs() {
        assert_eq!(to_dbfs(u16::MAX), 0.0);
        assert!((to_dbfs(32768) + 6.02).abs() < 0.01);
        assert_eq!(to_dbfs(0), f32::NEG_INFINITY);
    }
}
