//! Offline 128-bit (4x u32 limb) SpotifyId & SpotifyUri implementation
//! mirroring `librespot/core/src/spotify_id.rs` & `core/src/spotify_uri.rs`
//! @ 15e02e86c72d96dd39d548e3749f00abe39ffdde (MIT License).

const BASE62_DIGITS: &[u8; 62] =
    b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SpotifyId {
    pub limbs: [u32; 4], // big-endian: limbs[0] is most significant
}

impl SpotifyId {
    pub fn from_base16(src: &str) -> Result<Self, &'static str> {
        let b = src.as_bytes();
        if b.len() != 32 {
            return Err("invalid base16 id");
        }
        let mut limbs = [0u32; 4];
        for i in 0..4 {
            let mut v = 0u32;
            for j in 0..8 {
                let c = b[i * 8 + j];
                let d = match c {
                    b'0'..=b'9' => (c - b'0') as u32,
                    b'a'..=b'f' => (c - b'a' + 10) as u32,
                    b'A'..=b'F' => (c - b'A' + 10) as u32,
                    _ => return Err("invalid base16 id"),
                };
                v = (v << 4) | d;
            }
            limbs[i] = v;
        }
        Ok(Self { limbs })
    }

    pub fn from_base62(src: &str) -> Result<Self, &'static str> {
        let b = src.as_bytes();
        if b.len() != 22 {
            return Err("invalid base62 id");
        }
        let mut w = [0u32; 4];
        for &c in b {
            let p = match c {
                b'0'..=b'9' => (c - b'0') as u64,
                b'a'..=b'z' => (c - b'a' + 10) as u64,
                b'A'..=b'Z' => (c - b'A' + 36) as u64,
                _ => return Err("invalid base62 id"),
            };
            let mut carry = p;
            for k in (0..4).rev() {
                carry += (w[k] as u64) * 62;
                w[k] = carry as u32;
                carry >>= 32;
            }
            if carry != 0 {
                return Err("base62 overflow");
            }
        }
        Ok(Self { limbs: w })
    }

    pub fn to_base62(&self) -> String {
        let mut dst = [0u8; 22];
        let mut i = 0usize;
        for &limb in &self.limbs {
            let mut carry = limb as u64;
            for b in &mut dst[..i] {
                carry += (*b as u64) << 32;
                *b = (carry % 62) as u8;
                carry /= 62;
            }
            while carry > 0 {
                if i >= 22 {
                    break;
                }
                dst[i] = (carry % 62) as u8;
                carry /= 62;
                i += 1;
            }
        }
        let mut out = String::with_capacity(22);
        for &b in dst.iter().rev() {
            out.push(BASE62_DIGITS[b as usize] as char);
        }
        out
    }

    pub fn to_base16(&self) -> String {
        format!(
            "{:08x}{:08x}{:08x}{:08x}",
            self.limbs[0], self.limbs[1], self.limbs[2], self.limbs[3]
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedUri {
    pub kind: String,
    pub canonical: String,
    pub playable: bool,
}

pub fn parse_spotify_uri(src: &str) -> Result<ParsedUri, &'static str> {
    let parts: Vec<&str> = src.split(':').collect();
    if parts.len() < 3 || parts[0] != "spotify" {
        return Err("invalid spotify uri");
    }
    if parts[1] == "user" {
        if parts.len() < 5 || parts[2].is_empty() || parts[3] != "playlist" {
            return Err("invalid user playlist uri");
        }
        let id = SpotifyId::from_base62(parts[4])?;
        let b62 = id.to_base62();
        return Ok(ParsedUri {
            kind: "playlist".to_string(),
            canonical: format!("spotify:user:{}:playlist:{}", parts[2], b62),
            playable: false,
        });
    }
    let kind = parts[1];
    match kind {
        "track" | "album" | "artist" | "episode" | "show" | "playlist" => {
            if parts.len() != 3 {
                return Err("invalid spotify uri");
            }
            let id = SpotifyId::from_base62(parts[2])?;
            let b62 = id.to_base62();
            let playable = matches!(kind, "track" | "episode");
            Ok(ParsedUri {
                kind: kind.to_string(),
                canonical: format!("spotify:{}:{}", kind, b62),
                playable,
            })
        }
        "local" => {
            if parts.len() != 6 {
                return Err("invalid local uri");
            }
            let secs: u64 = parts[5].parse().map_err(|_| "invalid local duration")?;
            Ok(ParsedUri {
                kind: "local".to_string(),
                canonical: format!("spotify:local:{}:{}:{}:{}", parts[2], parts[3], parts[4], secs),
                playable: true,
            })
        }
        _ => Err("unknown spotify uri kind"),
    }
}

pub fn uri_from_kind_and_b16(kind: &str, hex_id: &str) -> Result<ParsedUri, &'static str> {
    let id = SpotifyId::from_base16(hex_id)?;
    let b62 = id.to_base62();
    let playable = match kind {
        "track" | "episode" => true,
        "album" | "artist" | "show" | "playlist" => false,
        _ => return Err("unknown spotify uri kind"),
    };
    Ok(ParsedUri {
        kind: kind.to_string(),
        canonical: format!("spotify:{}:{}", kind, b62),
        playable,
    })
}
