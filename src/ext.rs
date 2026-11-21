//! Chrome extensions for packed apps (WebView2 loads unpacked extension folders).
//!
//! Each entry in `extensions` can be:
//! * a Chrome Web Store link — `https://chromewebstore.google.com/detail/name/<id>`
//! * a bare extension id — `ddkjiahejlhfcafbddmgiahcphecmpfh`
//! * a local unpacked folder, `.crx` or `.zip` file
//!
//! Missing ones are downloaded/unpacked into `<data dir>\extensions\<id>` on launch,
//! so copying the exe + json to another PC installs them automatically.

use std::io::Cursor;
use std::path::{Path, PathBuf};

/// Extract a 32-char extension id (letters a–p) from a link or bare id.
pub fn parse_id(s: &str) -> Option<String> {
    s.split(|c: char| !c.is_ascii_alphanumeric())
        .find(|p| p.len() == 32 && p.chars().all(|c| ('a'..='p').contains(&c)))
        .map(|p| p.to_string())
}

/// Strip the CRX2/CRX3 header and return the inner zip bytes.
pub fn crx_to_zip(b: &[u8]) -> Option<&[u8]> {
    if b.starts_with(b"PK\x03\x04") {
        return Some(b);
    }
    if b.len() < 16 || &b[..4] != b"Cr24" {
        return None;
    }
    let u = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap()) as usize;
    let start = match u(4) {
        3 => 12 + u(8),
        2 => 16 + u(8) + u(12),
        _ => return None,
    };
    b.get(start..)
}

fn unzip(zip: &[u8], dest: &Path) -> Result<(), String> {
    let tmp = dest.with_extension("tmp");
    let _ = std::fs::remove_dir_all(&tmp);
    zip::ZipArchive::new(Cursor::new(zip))
        .and_then(|mut z| z.extract(&tmp))
        .map_err(|e| format!("unzip: {e}"))?;
    // Chrome's signature folder isn't needed and WebView2 may reject it.
    let _ = std::fs::remove_dir_all(tmp.join("_metadata"));
    if !tmp.join("manifest.json").exists() {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err("no manifest.json in extension".into());
    }
    let _ = std::fs::remove_dir_all(dest);
    std::fs::rename(&tmp, dest).map_err(|e| e.to_string())
}

fn download_crx(id: &str) -> Result<Vec<u8>, String> {
    let url = format!(
        "https://clients2.google.com/service/update2/crx?response=redirect&prodversion=131.0&acceptformat=crx2,crx3&x=id%3D{id}%26uc"
    );
    let mut resp = ureq::get(&url)
        .call()
        .map_err(|e| format!("download {id}: {e}"))?;
    resp.body_mut()
        .with_config()
        .limit(100 * 1024 * 1024)
        .read_to_vec()
        .map_err(|e| format!("download {id}: {e}"))
}

/// Make sure every listed extension exists unpacked under `ext_dir`.
/// Folders no longer listed are removed. Returns human-readable errors (non-fatal).
pub fn sync(list: &[String], ext_dir: &Path) -> Vec<String> {
    let mut errors = vec![];
    let _ = std::fs::create_dir_all(ext_dir);
    let mut wanted: Vec<PathBuf> = vec![];

    for item in list.iter().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        let local = Path::new(item);
        let result = if local.exists() {
            let key = local
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "local".into());
            let dest = ext_dir.join(format!("local_{key}"));
            wanted.push(dest.clone());
            if local.is_dir() {
                copy_dir(local, &dest).map_err(|e| e.to_string())
            } else if dest.join("manifest.json").exists() {
                Ok(())
            } else {
                std::fs::read(local)
                    .map_err(|e| e.to_string())
                    .and_then(|b| {
                        crx_to_zip(&b)
                            .ok_or("not a .crx/.zip".to_string())
                            .map(|z| z.to_vec())
                    })
                    .and_then(|z| unzip(&z, &dest))
            }
        } else if let Some(id) = parse_id(item) {
            let dest = ext_dir.join(&id);
            wanted.push(dest.clone());
            if dest.join("manifest.json").exists() {
                Ok(())
            } else {
                download_crx(&id).and_then(|b| {
                    let z = crx_to_zip(&b)
                        .ok_or(format!("{id}: not a valid CRX (is the id right?)"))?;
                    unzip(z, &dest)
                })
            }
        } else {
            Err(format!("not an extension link, id or path: {item}"))
        };
        if let Err(e) = result {
            errors.push(e);
        }
    }

    // Remove extensions that were taken out of the list.
    if let Ok(rd) = std::fs::read_dir(ext_dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() && !wanted.contains(&p) {
                let _ = std::fs::remove_dir_all(&p);
            }
        }
    }
    errors
}

fn copy_dir(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for e in std::fs::read_dir(src)? {
        let e = e?;
        let to = dst.join(e.file_name());
        if e.file_type()?.is_dir() {
            copy_dir(&e.path(), &to)?;
        } else {
            std::fs::copy(e.path(), to)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids() {
        let id = "ddkjiahejlhfcafbddmgiahcphecmpfh";
        assert_eq!(
            parse_id(&format!(
                "https://chromewebstore.google.com/detail/ublock-origin-lite/{id}"
            ))
            .unwrap(),
            id
        );
        assert_eq!(
            parse_id(&format!(
                "https://chromewebstore.google.com/detail/{id}?hl=en"
            ))
            .unwrap(),
            id
        );
        assert_eq!(parse_id(id).unwrap(), id);
        assert!(parse_id("https://example.com/foo").is_none());
    }

    #[test]
    fn crx3_header() {
        let mut b = b"Cr24".to_vec();
        b.extend(3u32.to_le_bytes());
        b.extend(4u32.to_le_bytes());
        b.extend([9, 9, 9, 9]);
        b.extend(b"PK\x03\x04rest");
        assert_eq!(crx_to_zip(&b).unwrap(), b"PK\x03\x04rest");
    }
}
