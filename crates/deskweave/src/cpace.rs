// SPDX-License-Identifier: GPL-3.0-only

//! CPace as draft-irtf-cfrg-cpace-21 describes it, with ristretto255 and SHA-512, in the initiator/responder form, and the key
//! confirmation of its section 10.4. A, the initiator, is the computer that shows the number: its point goes first. B types it.
//! The associated data of both are empty.

use curve25519_dalek::ristretto::{CompressedRistretto, RistrettoPoint};
use curve25519_dalek::scalar::Scalar;
use curve25519_dalek::traits::IsIdentity;
use ring::digest::{Context, SHA512, digest};
use ring::hmac;
use zeroize::Zeroize;

const DSI: &[u8] = b"CPaceRistretto255";
/// The input block size of SHA-512.
const BLOCK: usize = 128;
/// The first part of the channel identifier CI.
pub const CHANNEL: &[u8] = b"weave number 1";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// A: shows the number.
    Shows,
    /// B: types it.
    Types,
}

fn prepend_len(part: &[u8], out: &mut Vec<u8>) {
    let mut len = part.len();
    loop {
        let low = (len & 0x7f) as u8;
        len >>= 7;
        if len == 0 {
            out.push(low);
            break;
        }
        out.push(low | 0x80);
    }
    out.extend_from_slice(part);
}

fn lv_cat(parts: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    for part in parts {
        prepend_len(part, &mut out);
    }
    out
}

/// CI: the fixed text, then the public keys (SPKI) of the TLS connection, of the one that shows first.
pub fn channel(shows: &[u8], types: &[u8]) -> Vec<u8> {
    lv_cat(&[CHANNEL, shows, types])
}

/// `G.calculate_generator`, section 8.3.
fn generator(prs: &[u8], ci: &[u8], sid: &[u8]) -> RistrettoPoint {
    let mut lens = Vec::new();
    prepend_len(prs, &mut lens);
    prepend_len(DSI, &mut lens);
    let zpad = vec![0; BLOCK.saturating_sub(lens.len() + 1)];
    let mut gen_str = lv_cat(&[DSI, prs, &zpad, ci, sid]);
    let mut hash: [u8; 64] = digest(&SHA512, &gen_str)
        .as_ref()
        .try_into()
        .unwrap_or([0; 64]);
    gen_str.zeroize();
    let g = RistrettoPoint::from_uniform_bytes(&hash);
    hash.zeroize();
    g
}

/// One side of a try, after its own point.
pub struct Party {
    y: Scalar,
    point: [u8; 32],
    role: Role,
    sid: [u8; 64],
}

impl Drop for Party {
    fn drop(&mut self) {
        self.y.zeroize();
    }
}

/// `G.sample_scalar`, section 8.3: the bits above the 252nd are cleared.
fn scalar(mut random: [u8; 32]) -> Scalar {
    random[31] &= 0x0f;
    let y = Scalar::from_bytes_mod_order(random);
    random.zeroize();
    y
}

impl Party {
    /// `number`: 0 to 9999, as four ASCII digits. `sid`: the random bytes of the one that types, then of the one that shows.
    /// `random`: fresh, for the scalar.
    pub fn new(number: u16, role: Role, sid: [u8; 64], ci: &[u8], random: [u8; 32]) -> Self {
        let mut prs = format!("{number:04}").into_bytes();
        let party = Self::with_password(&prs, role, sid, ci, scalar(random));
        prs.zeroize();
        party
    }

    fn with_password(prs: &[u8], role: Role, sid: [u8; 64], ci: &[u8], y: Scalar) -> Self {
        let point = (generator(prs, ci, &sid) * y).compress().to_bytes();
        Self {
            y,
            point,
            role,
            sid,
        }
    }

    pub fn point(&self) -> [u8; 32] {
        self.point
    }

    /// The keys, or `None` if the other point is no point, gives the neutral one, or is ours.
    pub fn finish(&self, theirs: &[u8; 32]) -> Option<Keys> {
        if *theirs == self.point {
            return None;
        }
        let mut k = scalar_mult_vfy(&self.y, theirs)?;
        let (ya, yb) = match self.role {
            Role::Shows => (self.point, *theirs),
            Role::Types => (*theirs, self.point),
        };
        let mut isk = isk(&self.sid, &k, (&ya, b""), (&yb, b""));
        k.zeroize();
        let mut mac = Context::new(&SHA512);
        mac.update(b"CPaceMac");
        mac.update(&self.sid);
        mac.update(&isk);
        isk.zeroize();
        let mut mac_key: [u8; 64] = mac.finish().as_ref().try_into().unwrap_or([0; 64]);
        let key = hmac::Key::new(hmac::HMAC_SHA256, &mac_key);
        mac_key.zeroize();
        Some(Keys { key, ya, yb })
    }
}

/// `G.scalar_mult_vfy`: `None` stands for the neutral element.
fn scalar_mult_vfy(y: &Scalar, x: &[u8; 32]) -> Option<[u8; 32]> {
    let x = CompressedRistretto(*x).decompress()?;
    let k = x * y;
    (!k.is_identity()).then(|| k.compress().to_bytes())
}

/// The ISK of section 7.2, with `transcript_ir`.
fn isk(sid: &[u8], k: &[u8], (ya, ada): (&[u8], &[u8]), (yb, adb): (&[u8], &[u8])) -> [u8; 64] {
    let dsi = [DSI, b"_ISK"].concat();
    let mut all = lv_cat(&[&dsi, sid, k]);
    all.extend(lv_cat(&[ya, ada]));
    all.extend(lv_cat(&[yb, adb]));
    let isk = digest(&SHA512, &all).as_ref().try_into().unwrap_or([0; 64]);
    all.zeroize();
    isk
}

/// What both sides have after their points, if their numbers are the same.
pub struct Keys {
    key: hmac::Key,
    ya: [u8; 32],
    yb: [u8; 32],
}

impl Keys {
    fn message(&self, role: Role) -> Vec<u8> {
        let point = match role {
            Role::Shows => &self.ya,
            Role::Types => &self.yb,
        };
        lv_cat(&[point, b""])
    }

    /// The proof of the one in `role`: HMAC-SHA-256 over its own point, section 10.4.
    pub fn proof(&self, role: Role) -> [u8; 32] {
        let tag = hmac::sign(&self.key, &self.message(role));
        tag.as_ref().try_into().unwrap_or([0; 32])
    }

    /// Compares in constant time.
    pub fn check(&self, role: Role, proof: &[u8; 32]) -> bool {
        hmac::verify(&self.key, &self.message(role), proof).is_ok()
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn hex(text: &str) -> Vec<u8> {
        let text: String = text.split_whitespace().collect();
        let byte = |i| u8::from_str_radix(&text[i..i + 2], 16).expect("hex");
        (0..text.len()).step_by(2).map(byte).collect()
    }

    fn array<const N: usize>(text: &str) -> [u8; N] {
        hex(text).try_into().expect("its length")
    }

    // The values of appendix B.3 of the draft.
    const CI: &str = "0b415f696e69746961746f720b425f726573706f6e646572";
    const SID: &str = "7e4b4791d6a8ef019b936c79fb7f2c57";
    const YA_SCALAR: &str = "da3d23700a9e5699258aef94dc060dfda5ebb61f02a5ea77fad53f4ff0976d08";
    const YB_SCALAR: &str = "d2316b454718c35362d83d69df6320f38578ed5984651435e2949762d900b80d";
    const YA: &str = "d6bac480f2c386c394efc7c47adb9925dcd2630b64f240c50f8d0eec482b9157";
    const YB: &str = "3ea7e0b19560d7c0b0f5734f63b955286dfa8232b5ebe63324e2d9e7433f7258";
    const K: &str = "80b69a8a76457ab6a4d7f887a4bf6b55a2f80ac19c333f917a05fc9887c8b40f";

    #[test]
    fn the_values_of_the_draft() {
        let (ci, sid) = (hex(CI), hex(SID));
        assert_eq!(
            lv_cat(&[b"1234", b"5", b"", b"678"]),
            hex("0431323334013500033637 38")
        );
        let g = generator(b"Password", &ci, &sid);
        let g_hex = "222b6b195fe84b1652badb6f6a3ae3d24341e7306967f0b8115b40d5698c7e56";
        assert_eq!(g.compress().to_bytes(), array(g_hex));
        let ya = scalar(array(YA_SCALAR));
        let yb = scalar(array(YB_SCALAR));
        assert_eq!((g * ya).compress().to_bytes(), array(YA));
        assert_eq!((g * yb).compress().to_bytes(), array(YB));
        let k = scalar_mult_vfy(&ya, &array(YB)).expect("a point");
        assert_eq!(k, array(K));
        assert_eq!(scalar_mult_vfy(&yb, &array(YA)), Some(k));
        let isk = isk(&sid, &k, (&hex(YA), b"ADa"), (&hex(YB), b"ADb"));
        let isk_hex = "b69effbf61b51d56401c0f65601abe428de8206feaaf0e32198896dc
            ae7b35cd2b38950a39dfd5d4a79164614c2984f7daa460b588c1e80c3fa2068af7900447";
        assert_eq!(isk, array(isk_hex));

        // B.3.10 and B.3.11.
        let s = Scalar::from_bytes_mod_order(array(
            "7cd0e075fa7955ba52c02759a6c90dbbfc10e6d40aea8d283e407d88cf538a05",
        ));
        let x = "2c3c6b8c4f3800e7aef6864025b4ed79bd599117e427c41bd47d93d654b4a51c";
        let sx = "7c13645fe790a468f62c39beb7388e541d8405d1ade69d1778c5fe3e7f6b600e";
        assert_eq!(scalar_mult_vfy(&s, &array(x)), Some(array(sx)));
        let not_a_point = "2b3c6b8c4f3800e7aef6864025b4ed79bd599117e427c41bd47d93d654b4a51c";
        assert_eq!(scalar_mult_vfy(&s, &array(not_a_point)), None);
        assert_eq!(scalar_mult_vfy(&s, &[0; 32]), None);
    }

    /// The worked example in `docs/protocol.md`.
    #[test]
    fn the_worked_example() {
        let ci = channel(b"SPKI shows", b"SPKI types");
        let ci_hex = "0e7765617665206e756d62657220310a53504b492073686f77730a53504b49207479706573";
        assert_eq!(ci, hex(ci_hex));
        let sid: [u8; 64] = [[0x11; 32], [0x22; 32]].concat().try_into().expect("64");
        let shows = Party::new(4827, Role::Shows, sid, &ci, [0x33; 32]);
        let types = Party::new(4827, Role::Types, sid, &ci, [0x44; 32]);
        let ya = "283c24dafc9268104b0de01f3a2277331929796fdcb0ca7b0d8666e6f4429416";
        let yb = "32123c2c90c4a2ee92781a7b22b9f05882e820e4dc3a78abc083e539eeb04f2c";
        assert_eq!((shows.point(), types.point()), (array(ya), array(yb)));
        let g = "c0aa91f7673cd3eab6f75eb323532adc9c626e8d291a9ad67870ebab6e859856";
        assert_eq!(
            generator(b"4827", &ci, &sid).compress().to_bytes(),
            array(g)
        );
        let k = "52ed66ca6884b4cb1303a161f98b4f4873d3ffbd4b19d10c2fdfd5045722d15b";
        assert_eq!(
            scalar_mult_vfy(&scalar([0x33; 32]), &array(yb)),
            Some(array(k))
        );
        let isk_hex = "db891260a32ffe6a951cda2c880ac8d966883acf6ff3cef4a30f8aa408f9ab24
            1086bb48567834feb7bba3ec5e6c9bd9fdcb90257f64c255743e0629808fbc6e";
        let isk = isk(
            &sid,
            &array::<32>(k),
            (&array::<32>(ya), b""),
            (&array::<32>(yb), b""),
        );
        assert_eq!(isk, array(isk_hex));
        let mac_key = "532744a3961674d760583238eef1f57fa8156fa29458c0a4de43a527b4b577d6
            1838df139667146ba5c897daceeca5a601c1753ba7439d598f1743f63909c5f7";
        let mac = digest(&SHA512, &[b"CPaceMac".as_slice(), &sid, &isk].concat());
        assert_eq!(mac.as_ref(), hex(mac_key));
        let proof_shows = "e20f296724980b31e70bc6ae8b653d9ba416108d4e466e2e911f8f56a45e63cc";
        let proof_types = "5e97ba343dc1bf815a00b1e1f5fb9f52ec048200a1db72fd2c040400601a2b30";
        for keys in [shows.finish(&array(yb)), types.finish(&array(ya))] {
            let keys = keys.expect("keys");
            assert_eq!(keys.proof(Role::Shows), array(proof_shows));
            assert_eq!(keys.proof(Role::Types), array(proof_types));
        }
    }

    fn pair(shown: u16, typed: u16, keys: (&[u8], &[u8])) -> (Party, Party) {
        let sid = [7; 64];
        let shows = Party::new(shown, Role::Shows, sid, &channel(keys.0, keys.1), [1; 32]);
        let types = Party::new(typed, Role::Types, sid, &channel(keys.0, keys.1), [2; 32]);
        (shows, types)
    }

    #[test]
    fn only_the_same_number_and_the_same_keys_agree() {
        let (shows, types) = pair(4827, 4827, (b"a", b"b"));
        let (a, b) = (
            shows.finish(&types.point()).expect("keys"),
            types.finish(&shows.point()).expect("keys"),
        );
        assert!(a.check(Role::Types, &b.proof(Role::Types)));
        assert!(b.check(Role::Shows, &a.proof(Role::Shows)));
        // A proof of the one role is none of the other.
        assert!(!a.check(Role::Shows, &b.proof(Role::Types)));
        assert_ne!(a.proof(Role::Shows), a.proof(Role::Types));

        for (shown, typed, theirs) in [(4827, 4828, b"b"), (0, 4827, b"b"), (4827, 4827, b"c")] {
            let (shows, _) = pair(shown, typed, (b"a", b"b"));
            let (_, types) = pair(shown, typed, (b"a", theirs));
            let types = if shown == typed {
                types
            } else {
                pair(shown, typed, (b"a", b"b")).1
            };
            let a = shows.finish(&types.point()).expect("keys");
            let b = types.finish(&shows.point()).expect("keys");
            assert!(
                !a.check(Role::Types, &b.proof(Role::Types)),
                "{shown} {typed}"
            );
        }

        // Its own point, the neutral one, and no point at all end it.
        let (shows, _) = pair(1, 1, (b"a", b"b"));
        assert!(shows.finish(&shows.point()).is_none());
        assert!(shows.finish(&[0; 32]).is_none());
        assert!(shows.finish(&[0xff; 32]).is_none());
    }
}
