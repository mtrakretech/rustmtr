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

/// Install every listed extension under `<data>/extensions` (enabled, loaded by WebView2) or
/// `<data>/extensions_off` (disabled). Unlisted ones are removed. Errors are non-fatal.
/// Install every listed extension into `ext_dir`. With `prune`, folders not listed are removed
/// (only for a private per-app folder — a shared folder is used by other apps too).
pub fn sync(list: &[String], ext_dir: &Path, prune: bool) -> Vec<String> {
    let _ = std::fs::create_dir_all(ext_dir);
    install(list, ext_dir, prune)
}

/// Install a single extension (link / id / path) without touching the others.
/// Returns its folder.
pub fn install_one(item: &str, ext_dir: &Path) -> Result<PathBuf, String> {
    let _ = std::fs::create_dir_all(ext_dir);
    if let Some(e) = install(&[item.to_string()], ext_dir, false)
        .into_iter()
        .next()
    {
        return Err(e);
    }
    let local = Path::new(item.trim());
    let dest = if local.exists() {
        ext_dir.join(format!(
            "local_{}",
            local
                .file_stem()
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "local".into())
        ))
    } else {
        ext_dir.join(parse_id(item).ok_or("not an extension link or id")?)
    };
    Ok(dest)
}

/// Does a settings entry (link / id / path) refer to this extension?
pub fn entry_matches(entry: &str, id: &str, folder: &str) -> bool {
    parse_id(entry).as_deref() == Some(id)
        || Path::new(entry.trim())
            .file_stem()
            .map(|s| format!("local_{}", s.to_string_lossy()) == folder)
            .unwrap_or(false)
}

fn install(list: &[String], ext_dir: &Path, prune: bool) -> Vec<String> {
    let mut errors = vec![];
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
                    unzip(z, &dest)?;
                    // Pin the extension id to its Web Store id so popups have a stable URL.
                    if let Some(key) = crx_public_key(&b, &id) {
                        set_manifest_key(&dest, &key);
                    }
                    Ok(())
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
    if !prune {
        return errors;
    }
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

// ---- extension id / key --------------------------------------------------------------------

/// Chrome extension id from a DER public key: first 16 bytes of sha256, hex digits 0-f → a-p.
pub fn id_from_key(key: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(key)[..16]
        .iter()
        .flat_map(|b| [b >> 4, b & 0xf])
        .map(|n| (b'a' + n) as char)
        .collect()
}

fn varint(b: &[u8], i: &mut usize) -> Option<u64> {
    let mut v = 0u64;
    for shift in (0..64).step_by(7) {
        let byte = *b.get(*i)?;
        *i += 1;
        v |= ((byte & 0x7f) as u64) << shift;
        if byte & 0x80 == 0 {
            return Some(v);
        }
    }
    None
}

/// Iterate (field, bytes) of length-delimited protobuf fields.
fn pb_fields(b: &[u8]) -> Vec<(u64, &[u8])> {
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        let Some(tag) = varint(b, &mut i) else { break };
        match tag & 7 {
            0 => {
                if varint(b, &mut i).is_none() {
                    break;
                }
            }
            2 => {
                let Some(len) = varint(b, &mut i) else { break };
                let end = i + len as usize;
                if end > b.len() {
                    break;
                }
                out.push((tag >> 3, &b[i..end]));
                i = end;
            }
            1 => i += 8,
            5 => i += 4,
            _ => break,
        }
    }
    out
}

/// Public key from a CRX3 header whose id matches `id`.
pub fn crx_public_key(crx: &[u8], id: &str) -> Option<Vec<u8>> {
    if crx.len() < 12 || &crx[..4] != b"Cr24" || u32::from_le_bytes(crx[4..8].try_into().ok()?) != 3
    {
        return None;
    }
    let hlen = u32::from_le_bytes(crx[8..12].try_into().ok()?) as usize;
    let header = crx.get(12..12 + hlen)?;
    pb_fields(header)
        .into_iter()
        .filter(|(f, _)| *f == 2 || *f == 3) // sha256_with_rsa / sha256_with_ecdsa proofs
        .flat_map(|(_, proof)| pb_fields(proof))
        .filter(|(f, _)| *f == 1)
        .map(|(_, k)| k.to_vec())
        .find(|k| id_from_key(k) == id)
}

pub fn b64(data: &[u8]) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        for k in 0..4 {
            if k <= c.len() {
                s.push(T[(n >> (18 - 6 * k)) as usize & 63] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

fn read_manifest(dir: &Path) -> Option<serde_json::Value> {
    let t = std::fs::read_to_string(dir.join("manifest.json")).ok()?;
    serde_json::from_str(t.trim_start_matches('\u{feff}')).ok()
}

fn set_manifest_key(dir: &Path, key: &[u8]) {
    if let Some(mut m) = read_manifest(dir) {
        m["key"] = b64(key).into();
        if let Ok(t) = serde_json::to_string_pretty(&m) {
            let _ = std::fs::write(dir.join("manifest.json"), t);
        }
    }
}

// ---- info for the toolbar / menus ------------------------------------------------------------

#[derive(serde::Serialize, Clone, Debug)]
pub struct ExtInfo {
    pub id: String,
    pub name: String,
    /// `chrome-extension://<id>/<popup>` if the extension has a toolbar popup.
    pub popup: Option<String>,
    /// Options page, if any.
    pub options: Option<String>,
    /// Icon as a data: URL (for the toolbar).
    pub icon: Option<String>,
    pub enabled: bool,
    /// Folder name under data\extensions.
    pub folder: String,
    /// Id WebView2 actually assigned (filled at runtime; popups use this).
    pub rt_id: Option<String>,
    /// Chrome Web Store page (for store extensions).
    pub store: Option<String>,
}

impl ExtInfo {
    fn page(&self, url: &Option<String>) -> Option<String> {
        let u = url.clone()?;
        // Linux: served by the app itself (extlinux.rs), not by the browser engine.
        #[cfg(not(windows))]
        return Some(u.replacen("chrome-extension://", "rpext://", 1));
        #[cfg(windows)]
        Some(match &self.rt_id {
            Some(rt) => u.replacen(
                &format!("chrome-extension://{}/", self.id),
                &format!("chrome-extension://{rt}/"),
                1,
            ),
            None => u,
        })
    }
    pub fn popup_url(&self) -> Option<String> {
        self.page(&self.popup)
    }
    pub fn options_url(&self) -> Option<String> {
        self.page(&self.options)
    }
}

fn localized(dir: &Path, m: &serde_json::Value, s: &str) -> String {
    let Some(key) = s.strip_prefix("__MSG_").and_then(|k| k.strip_suffix("__")) else {
        return s.to_string();
    };
    let loc = m["default_locale"].as_str().unwrap_or("en");
    let msgs: Option<serde_json::Value> =
        std::fs::read_to_string(dir.join("_locales").join(loc).join("messages.json"))
            .ok()
            .and_then(|t| serde_json::from_str(t.trim_start_matches('\u{feff}')).ok());
    msgs.and_then(|v| {
        v.as_object()?
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .and_then(|(_, e)| e["message"].as_str().map(String::from))
    })
    .unwrap_or_else(|| key.to_string())
}

fn info(dir: &Path, enabled: bool) -> Option<ExtInfo> {
    let m = read_manifest(dir)?;
    let id = m["key"]
        .as_str()
        .and_then(b64_decode)
        .map(|k| id_from_key(&k))
        .unwrap_or_else(|| {
            dir.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string()
        });
    let action = if m["action"].is_object() {
        &m["action"]
    } else {
        &m["browser_action"]
    };
    let page = |p: Option<&str>| {
        p.map(|p| format!("chrome-extension://{id}/{}", p.trim_start_matches('/')))
    };
    let popup = page(action["default_popup"].as_str());
    let options = page(
        m["options_page"]
            .as_str()
            .or(m["options_ui"]["page"].as_str()),
    );
    // Biggest icon from icons / action.default_icon
    let icon_path = [&m["icons"], &action["default_icon"]]
        .iter()
        .filter_map(|v| v.as_object())
        .flat_map(|o| o.iter())
        .filter_map(|(k, v)| Some((k.parse::<u32>().ok()?, v.as_str()?)))
        .max_by_key(|(k, _)| *k)
        .map(|(_, v)| v.to_string())
        .or_else(|| action["default_icon"].as_str().map(String::from));
    let icon = icon_path.and_then(|p| {
        let bytes = std::fs::read(dir.join(p.trim_start_matches('/'))).ok()?;
        let mime = if p.ends_with(".svg") {
            "image/svg+xml"
        } else {
            "image/png"
        };
        Some(format!("data:{mime};base64,{}", b64(&bytes)))
    });
    let folder = dir
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string();
    let store = parse_id(&folder).map(|i| format!("https://chromewebstore.google.com/detail/{i}"));
    Some(ExtInfo {
        name: localized(dir, &m, m["name"].as_str().unwrap_or("Extension")),
        id,
        popup,
        options,
        icon,
        enabled,
        folder,
        rt_id: None,
        store,
    })
}

/// All installed extensions (enabled first).
/// Extensions in `ext_dir`. With `only`, just those referenced by these settings entries.
pub fn list(ext_dir: &Path, disabled: &[String], only: Option<&[String]>) -> Vec<ExtInfo> {
    let mut out = vec![];
    if let Ok(rd) = std::fs::read_dir(ext_dir) {
        let mut dirs: Vec<_> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        dirs.sort();
        out.extend(dirs.iter().filter_map(|d| info(d, true)));
    }
    if let Some(entries) = only {
        out.retain(|e| entries.iter().any(|x| entry_matches(x, &e.id, &e.folder)));
    }
    for e in &mut out {
        e.enabled = !disabled.contains(&e.id);
    }
    out
}

fn b64_decode(s: &str) -> Option<Vec<u8>> {
    let val = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        } as u32)
    };
    let clean: Vec<u8> = s
        .bytes()
        .filter(|c| !c.is_ascii_whitespace() && *c != b'=')
        .collect();
    let mut out = Vec::with_capacity(clean.len() * 3 / 4);
    for c in clean.chunks(4) {
        let mut n = 0u32;
        for (i, &ch) in c.iter().enumerate() {
            n |= val(ch)? << (18 - 6 * i);
        }
        for i in 0..c.len().saturating_sub(1) {
            out.push((n >> (16 - 8 * i)) as u8);
        }
    }
    Some(out)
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
    fn b64_roundtrip_and_key_id() {
        for data in [&b""[..], b"a", b"ab", b"abc", b"hello world!!"] {
            assert_eq!(b64_decode(&b64(data)).unwrap(), data);
        }
        // id is 32 chars a-p
        let id = id_from_key(b"some key");
        assert_eq!(id.len(), 32);
        assert!(id.chars().all(|c| ('a'..='p').contains(&c)));
    }

    #[test]
    fn crx3_key_extraction() {
        let key = b"FAKE-DER-PUBLIC-KEY".to_vec();
        let id = id_from_key(&key);
        // proof { 1: key, 2: sig }
        let mut proof = vec![0x0a, key.len() as u8];
        proof.extend(&key);
        proof.extend([0x12, 2, 0xAA, 0xBB]);
        let mut header = vec![0x12, proof.len() as u8];
        header.extend(&proof);
        let mut crx = b"Cr24".to_vec();
        crx.extend(3u32.to_le_bytes());
        crx.extend((header.len() as u32).to_le_bytes());
        crx.extend(&header);
        crx.extend(b"PK\x03\x04");
        assert_eq!(crx_public_key(&crx, &id).unwrap(), key);
        assert!(crx_public_key(&crx, "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").is_none());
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
