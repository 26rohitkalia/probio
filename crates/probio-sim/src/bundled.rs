//! Zero-setup bundled `libngspice` & trusted XSPICE codemodel discovery with strict
//! FIPS 180-4 SHA-256 integrity verification and graceful fallback to KiCad / system installs.

use std::fmt::Write as _;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};

/// Canonical manifest filename placed alongside bundled `libngspice` and XSPICE `.cm` codemodels.
pub const BUNDLED_MANIFEST_FILENAME: &str = "manifest.sha256.json";

/// Minimum required XSPICE codemodels shipped in Probio's zero-setup bundle.
pub const REQUIRED_BUNDLED_CODEMODELS: &[&str] = &["digital.cm", "analog.cm", "spice2poly.cm"];

/// Single file entry inside `manifest.sha256.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundledArtifactEntry {
    pub filename: String,
    pub sha256: String,
}

/// On-disk SHA-256 manifest verifying bundled `libngspice` and XSPICE codemodels.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BundledSpiceManifest {
    pub schema_version: u32,
    pub libngspice: BundledArtifactEntry,
    pub codemodels: Vec<BundledArtifactEntry>,
}

/// Result of strictly verifying a bundled SPICE runtime directory against `manifest.sha256.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedBundledRuntime {
    pub bundle_dir: PathBuf,
    pub libngspice_path: PathBuf,
    pub codemodels_dir: PathBuf,
    pub verified_codemodels: Vec<PathBuf>,
}

/// Compute FIPS 180-4 SHA-256 digest of a byte slice (zero external crate dependencies).
#[must_use]
pub fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a_2f98,
        0x7137_4491,
        0xb5c0_fbcf,
        0xe9b5_dba5,
        0x3956_c25b,
        0x59f1_11f1,
        0x923f_82a4,
        0xab1c_5ed5,
        0xd807_aa98,
        0x1283_5b01,
        0x2431_85be,
        0x550c_7dc3,
        0x72be_5d74,
        0x80de_b1fe,
        0x9bdc_06a7,
        0xc19b_f174,
        0xe49b_69c1,
        0xefbe_4786,
        0x0fc1_9dc6,
        0x240c_a1cc,
        0x2de9_2c6f,
        0x4a74_84aa,
        0x5cb0_a9dc,
        0x76f9_88da,
        0x983e_5152,
        0xa831_c66d,
        0xb003_27c8,
        0xbf59_7fc7,
        0xc6e0_0bf3,
        0xd5a7_9147,
        0x06ca_6351,
        0x1429_2967,
        0x27b7_0a85,
        0x2e1b_2138,
        0x4d2c_6dfc,
        0x5338_0d13,
        0x650a_7354,
        0x766a_0abb,
        0x81c2_c92e,
        0x9272_2c85,
        0xa2bf_e8a1,
        0xa81a_664b,
        0xc24b_8b70,
        0xc76c_51a3,
        0xd192_e819,
        0xd699_0624,
        0xf40e_3585,
        0x106a_a070,
        0x19a4_c116,
        0x1e37_6c08,
        0x2748_774c,
        0x34b0_bcb5,
        0x391c_0cb3,
        0x4ed8_aa4a,
        0x5b9c_ca4f,
        0x682e_6ff3,
        0x748f_82ee,
        0x78a5_636f,
        0x84c8_7814,
        0x8cc7_0208,
        0x90be_fffa,
        0xa450_6ceb,
        0xbef9_a3f7,
        0xc671_78f2,
    ];

    let mut h: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0_u32; 64];
    for block in padded.chunks_exact(64) {
        for (i, chunk) in block.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = [0_u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// Format a 32-byte SHA-256 digest as lowercase hexadecimal.
#[must_use]
pub fn sha256_hex_bytes(data: &[u8]) -> String {
    let digest = sha256_bytes(data);
    let mut s = String::with_capacity(64);
    for b in digest {
        let _ = write!(s, "{b:02x}");
    }
    s
}

/// Compute lowercase hex SHA-256 digest of a file on disk.
pub fn sha256_hex_file(path: &Path) -> Result<String, String> {
    let mut f = fs::File::open(path)
        .map_err(|e| format!("failed to open `{}` for SHA-256 check: {e}", path.display()))?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf)
        .map_err(|e| format!("failed to read `{}` for SHA-256 check: {e}", path.display()))?;
    Ok(sha256_hex_bytes(&buf))
}

/// Verify a file's SHA-256 digest matches `expected_hex` (case-insensitive, 64 hex chars).
pub fn verify_file_sha256(path: &Path, expected_hex: &str) -> Result<(), String> {
    let expected = expected_hex.trim().to_ascii_lowercase();
    if expected.len() != 64 || !expected.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!(
            "invalid SHA-256 digest `{expected_hex}` for `{}`",
            path.display()
        ));
    }
    let actual = sha256_hex_file(path)?;
    if actual != expected {
        return Err(format!(
            "SHA-256 mismatch for `{}` (expected {expected}, got {actual})",
            path.display()
        ));
    }
    Ok(())
}

fn safe_single_filename(name: &str) -> Result<&str, String> {
    if name.is_empty()
        || name.contains('/')
        || name.contains('\\')
        || name.contains("..")
        || name.contains('\0')
    {
        return Err(format!("unsafe bundled artifact filename `{name}`"));
    }
    Ok(name)
}

/// Strictly validate a bundled SPICE runtime directory against its `manifest.sha256.json`.
///
/// Rejects path traversal, missing libraries, or any SHA-256 mismatch so Probio never loads
/// a corrupted or tampered `libngspice` or XSPICE codemodel.
pub fn verify_bundled_spice_dir(bundle_dir: &Path) -> Result<VerifiedBundledRuntime, String> {
    let manifest_path = bundle_dir.join(BUNDLED_MANIFEST_FILENAME);
    let raw = fs::read_to_string(&manifest_path).map_err(|e| {
        format!(
            "missing bundled manifest `{}`: {e}",
            manifest_path.display()
        )
    })?;
    let manifest: BundledSpiceManifest = serde_json::from_str(&raw).map_err(|e| {
        format!(
            "invalid bundled manifest `{}`: {e}",
            manifest_path.display()
        )
    })?;
    if manifest.schema_version != 1 {
        return Err(format!(
            "unsupported bundled manifest schema_version {}",
            manifest.schema_version
        ));
    }

    let lib_name = safe_single_filename(&manifest.libngspice.filename)?;
    let libngspice_path = bundle_dir.join(lib_name);
    verify_file_sha256(&libngspice_path, &manifest.libngspice.sha256)?;

    let codemodels_dir = if bundle_dir.join("ngspice").is_dir() {
        bundle_dir.join("ngspice")
    } else {
        bundle_dir.to_path_buf()
    };

    let mut verified_codemodels = Vec::with_capacity(manifest.codemodels.len());
    for entry in &manifest.codemodels {
        let cm_name = safe_single_filename(&entry.filename)?;
        let cm_path = codemodels_dir.join(cm_name);
        verify_file_sha256(&cm_path, &entry.sha256)?;
        verified_codemodels.push(cm_path);
    }

    Ok(VerifiedBundledRuntime {
        bundle_dir: bundle_dir.to_path_buf(),
        libngspice_path,
        codemodels_dir,
        verified_codemodels,
    })
}

/// The same, but only the first time: to read all of it takes a slow computer a while, and it is
/// asked for with every worker that starts.
pub(crate) fn verify_once(bundle_dir: &Path) -> Result<VerifiedBundledRuntime, String> {
    static KNOWN: Mutex<Option<(PathBuf, VerifiedBundledRuntime)>> = Mutex::new(None);
    let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, runtime)) = known.as_ref().filter(|(dir, _)| dir == bundle_dir) {
        return Ok(runtime.clone());
    }
    let runtime = verify_bundled_spice_dir(bundle_dir)?;
    *known = Some((bundle_dir.to_path_buf(), runtime.clone()));
    Ok(runtime)
}

/// Locate candidate bundled resource directories next to the current executable or via env override.
#[must_use]
pub fn bundled_spice_candidate_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(env_dir) = std::env::var_os("PROBIO_BUNDLED_SPICE_DIR") {
        let p = PathBuf::from(env_dir);
        if p.is_dir() {
            dirs.push(p);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            // macOS `.app/Contents/MacOS/probio-desktop` -> `.app/Contents/Resources/spice`
            if let Some(contents_dir) = exe_dir.parent() {
                let mac_res = contents_dir.join("Resources").join("spice");
                if mac_res.is_dir() {
                    dirs.push(mac_res);
                }
                // `/usr/bin/probio-desktop` -> `/usr/lib/Probio/spice`, also inside an AppImage.
                let linux_lib = contents_dir.join("lib").join("Probio").join("spice");
                if linux_lib.is_dir() {
                    dirs.push(linux_lib);
                }
            }
            // On Windows, and in a build folder, it is next to the program.
            let local_res = exe_dir.join("spice");
            if local_res.is_dir() {
                dirs.push(local_res);
            }
        }
    }
    dirs
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn sha256_matches_nist_fips_180_4_vectors() {
        assert_eq!(
            sha256_hex_bytes(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex_bytes(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex_bytes(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn bundled_runtime_verifies_valid_manifest_and_rejects_tampered_binary() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!("probio_bundle_test_{nonce}"));
        let cm_dir = dir.join("ngspice");
        fs::create_dir_all(&cm_dir).unwrap();

        let lib_bytes = b"fake-libngspice-dylib-payload-for-sha256-test";
        let dig_bytes = b"fake-digital-cm-payload";
        let ana_bytes = b"fake-analog-cm-payload";
        let poly_bytes = b"fake-spice2poly-cm-payload";
        fs::write(dir.join("libngspice.0.dylib"), lib_bytes).unwrap();
        fs::write(cm_dir.join("digital.cm"), dig_bytes).unwrap();
        fs::write(cm_dir.join("analog.cm"), ana_bytes).unwrap();
        fs::write(cm_dir.join("spice2poly.cm"), poly_bytes).unwrap();

        let manifest = BundledSpiceManifest {
            schema_version: 1,
            libngspice: BundledArtifactEntry {
                filename: "libngspice.0.dylib".to_string(),
                sha256: sha256_hex_bytes(lib_bytes),
            },
            codemodels: vec![
                BundledArtifactEntry {
                    filename: "digital.cm".to_string(),
                    sha256: sha256_hex_bytes(dig_bytes),
                },
                BundledArtifactEntry {
                    filename: "analog.cm".to_string(),
                    sha256: sha256_hex_bytes(ana_bytes),
                },
                BundledArtifactEntry {
                    filename: "spice2poly.cm".to_string(),
                    sha256: sha256_hex_bytes(poly_bytes),
                },
            ],
        };
        fs::write(
            dir.join(BUNDLED_MANIFEST_FILENAME),
            serde_json::to_string_pretty(&manifest).unwrap(),
        )
        .unwrap();

        // Valid bundle verifies cleanly
        let ok = verify_bundled_spice_dir(&dir).expect("valid bundle must pass SHA-256");
        assert_eq!(ok.verified_codemodels.len(), 3);
        assert_eq!(ok.libngspice_path, dir.join("libngspice.0.dylib"));

        // Flip 1 byte in digital.cm -> MUST fail strict SHA-256 check!
        let mut tampered = dig_bytes.to_vec();
        tampered[0] ^= 0x01;
        fs::write(cm_dir.join("digital.cm"), tampered).unwrap();
        let err = verify_bundled_spice_dir(&dir).expect_err("tampered codemodel must be rejected");
        assert!(err.contains("SHA-256 mismatch"), "unexpected err: {err}");

        // discover_environment_with_bundle_dir must reject tampered bundle & gracefully fall back!
        let fallback_env = crate::discover_environment_with_bundle_dir(Some(&dir));
        assert!(!fallback_env.bundled_runtime_verified);
        // Where another library is asked for, as on some CI machines, it is not even looked at.
        let asked_for_another = std::env::var_os("PROBIO_LIBNGSPICE").is_some();
        let says_so = fallback_env
            .degraded_mode_note
            .as_deref()
            .is_some_and(|n| n.contains("SHA-256 verification"));
        assert_eq!(says_so, !asked_for_another);

        let _ = fs::remove_dir_all(&dir);
    }
}
