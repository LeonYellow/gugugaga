//! Disk-persisted Document & Image Multi-Version History (`v1..vN`, `定稿 ★` + usage note,
//! stale-after-final counter, and binary snapshot payloads for Before/After Image Split Slider).

use serde_json::{json, Value};
use std::path::{Path, PathBuf};

use super::{Backend, Call, Reply};

#[derive(Clone, Debug)]
pub struct VersionMeta {
    pub id: String,
    pub label: String,
    pub at: u64,
    pub size_bytes: u64,
    pub is_binary: bool,
    pub sha256: String,
    pub finalized: bool,
    pub final_note: String,
}

impl VersionMeta {
    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "label": self.label,
            "at": self.at,
            "size_bytes": self.size_bytes,
            "is_binary": self.is_binary,
            "sha256": self.sha256,
            "finalized": self.finalized,
            "final_note": self.final_note,
        })
    }

    fn from_json(v: &Value) -> Self {
        Self {
            id: v["id"].as_str().unwrap_or_default().to_owned(),
            label: v["label"].as_str().unwrap_or("v?").to_owned(),
            at: v["at"].as_u64().unwrap_or(0),
            size_bytes: v["size_bytes"].as_u64().unwrap_or(0),
            is_binary: v["is_binary"] == true,
            sha256: v["sha256"].as_str().unwrap_or_default().to_owned(),
            finalized: v["finalized"] == true,
            final_note: v["final_note"].as_str().unwrap_or_default().to_owned(),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct VersionManifest {
    pub file_path: String,
    pub versions: Vec<VersionMeta>,
}

impl VersionManifest {
    fn versions_json(&self) -> Value {
        Value::Array(self.versions.iter().map(VersionMeta::to_json).collect())
    }

    fn to_json(&self) -> Value {
        json!({
            "file_path": self.file_path,
            "versions": self.versions_json(),
        })
    }

    fn from_json(v: &Value, fallback_path: &str) -> Self {
        Self {
            file_path: v["file_path"].as_str().unwrap_or(fallback_path).to_owned(),
            versions: v["versions"]
                .as_array()
                .into_iter()
                .flatten()
                .map(VersionMeta::from_json)
                .collect(),
        }
    }
}

fn store_dir(data_root: &Path, file_path: &str) -> PathBuf {
    let key = super::sha256(file_path.as_bytes());
    data_root.join("doc-versions").join(&key[..24])
}

fn load_manifest(dir: &Path, file_path: &str) -> VersionManifest {
    let p = dir.join("manifest.json");
    std::fs::read_to_string(&p)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .map(|v| VersionManifest::from_json(&v, file_path))
        .unwrap_or_else(|| VersionManifest {
            file_path: file_path.to_owned(),
            versions: Vec::new(),
        })
}

fn save_manifest(dir: &Path, manifest: &VersionManifest) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let bytes = serde_json::to_vec_pretty(&manifest.to_json()).map_err(|e| e.to_string())?;
    super::document::write_whole(&dir.join("manifest.json"), &bytes).map_err(|e| e.to_string())
}

fn payload_path(dir: &Path, version_id: &str) -> PathBuf {
    dir.join(format!("{version_id}.dat"))
}

/// Computes `(final_label, edits_since_final)` if a version is marked final and later edits exist.
pub fn stale_after_final(
    manifest: &VersionManifest,
    live_sha: Option<&str>,
) -> Option<(String, usize)> {
    let final_idx = manifest.versions.iter().rposition(|v| v.finalized)?;
    let final_ver = &manifest.versions[final_idx];
    let later_versions = manifest.versions.len().saturating_sub(final_idx + 1);
    let live_differs = live_sha.is_some_and(|s| !s.is_empty() && s != final_ver.sha256);
    let extra = if live_differs && later_versions == 0 {
        1
    } else {
        later_versions
    };
    (extra > 0).then(|| (final_ver.label.clone(), extra))
}

pub fn snapshot_file(
    data_root: &Path,
    file_path: &str,
    override_bytes: Option<&[u8]>,
    is_binary: bool,
) -> Result<(VersionMeta, VersionManifest), String> {
    let bytes = match override_bytes {
        Some(b) => b.to_vec(),
        None => std::fs::read(file_path).map_err(|e| e.to_string())?,
    };
    let dir = store_dir(data_root, file_path);
    let mut manifest = load_manifest(&dir, file_path);
    let hash = super::sha256(&bytes);
    if let Some(last) = manifest.versions.last() {
        if last.sha256 == hash {
            return Ok((last.clone(), manifest));
        }
    }
    let next_num = manifest.versions.len() + 1;
    let id = format!("v{next_num}-{}", &super::new_id()[..8]);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    super::document::write_whole(&payload_path(&dir, &id), &bytes).map_err(|e| e.to_string())?;
    let meta = VersionMeta {
        id,
        label: format!("v{next_num}"),
        at: super::now(),
        size_bytes: bytes.len() as u64,
        is_binary,
        sha256: hash,
        finalized: false,
        final_note: String::new(),
    };
    manifest.versions.push(meta.clone());
    // Keep up to 40 snapshots per document to bound disk usage cleanly.
    if manifest.versions.len() > 40 {
        let drop_n = manifest.versions.len() - 40;
        let dropped: Vec<VersionMeta> = manifest
            .versions
            .drain(0..drop_n)
            .filter(|v| !v.finalized)
            .collect();
        for old in dropped {
            let _ = std::fs::remove_file(payload_path(&dir, &old.id));
        }
    }
    save_manifest(&dir, &manifest)?;
    Ok((meta, manifest))
}

pub fn answer(backend: &Backend, call: &Call) -> Option<Reply> {
    let data_root = backend.data.clone();
    let first = call.arg(0).clone();
    match call.channel.as_str() {
        "docVersions:list" => Reply::later(move || {
            let fp = first["filePath"].as_str().unwrap_or_default();
            if fp.is_empty() {
                return Ok(json!({ "versions": [] }));
            }
            let dir = store_dir(&data_root, fp);
            let manifest = load_manifest(&dir, fp);
            let live_sha = std::fs::read(fp).ok().map(|b| super::sha256(&b));
            let stale = stale_after_final(&manifest, live_sha.as_deref());
            Ok(json!({
                "versions": manifest.versions_json(),
                "staleFinal": stale.map(|(lbl, n)| json!({ "label": lbl, "edits": n })),
            }))
        }),
        "docVersions:snapshot" => Reply::later(move || {
            let fp = first["filePath"].as_str().unwrap_or_default();
            if fp.is_empty() {
                return Err("missing filePath".into());
            }
            let is_binary = first["isBinary"] == true;
            let override_text = first["content"].as_str().map(str::as_bytes);
            let (meta, manifest) = snapshot_file(&data_root, fp, override_text, is_binary)?;
            let live_sha = override_text
                .map(super::sha256)
                .or_else(|| std::fs::read(fp).ok().map(|b| super::sha256(&b)));
            let stale = stale_after_final(&manifest, live_sha.as_deref());
            Ok(json!({
                "saved": meta.to_json(),
                "versions": manifest.versions_json(),
                "staleFinal": stale.map(|(lbl, n)| json!({ "label": lbl, "edits": n })),
            }))
        }),
        "docVersions:read" => Reply::later(move || {
            let fp = first["filePath"].as_str().unwrap_or_default();
            let vid = first["versionId"].as_str().unwrap_or_default();
            let dir = store_dir(&data_root, fp);
            let p = payload_path(&dir, vid);
            let bytes = std::fs::read(&p).map_err(|e| e.to_string())?;
            let manifest = load_manifest(&dir, fp);
            let is_bin = manifest
                .versions
                .iter()
                .find(|v| v.id == vid)
                .is_some_and(|v| v.is_binary);
            if is_bin {
                Ok(json!({ "payloadPath": p.to_string_lossy(), "isBinary": true }))
            } else {
                Ok(json!({
                    "content": String::from_utf8_lossy(&bytes).into_owned(),
                    "payloadPath": p.to_string_lossy(),
                    "isBinary": false,
                }))
            }
        }),
        "docVersions:markFinal" => Reply::later(move || {
            let fp = first["filePath"].as_str().unwrap_or_default();
            let vid = first["versionId"].as_str().unwrap_or_default();
            let finalized = first["finalized"] != false;
            let note = first["note"].as_str().unwrap_or_default().to_owned();
            let dir = store_dir(&data_root, fp);
            let mut manifest = load_manifest(&dir, fp);
            for v in &mut manifest.versions {
                if v.id == vid {
                    v.finalized = finalized;
                    if finalized {
                        v.final_note = note.clone();
                    }
                } else if finalized {
                    v.finalized = false;
                }
            }
            save_manifest(&dir, &manifest)?;
            let live_sha = std::fs::read(fp).ok().map(|b| super::sha256(&b));
            let stale = stale_after_final(&manifest, live_sha.as_deref());
            Ok(json!({
                "versions": manifest.versions_json(),
                "staleFinal": stale.map(|(lbl, n)| json!({ "label": lbl, "edits": n })),
            }))
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persists_snapshots_and_detects_stale_final() {
        let tmp =
            std::env::temp_dir().join(format!("gugugaga-docver-test-{}", super::super::now()));
        let fp = "/tmp/sample-doc.md";
        let (v1, _) = snapshot_file(&tmp, fp, Some(b"hello v1"), false).unwrap();
        let (v2, mut m) = snapshot_file(&tmp, fp, Some(b"hello v2"), false).unwrap();
        assert_eq!(v1.label, "v1");
        assert_eq!(v2.label, "v2");
        assert_eq!(m.versions.len(), 2);
        m.versions[0].finalized = true;
        let stale = stale_after_final(&m, Some(&v2.sha256));
        assert_eq!(stale, Some(("v1".into(), 1)));
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
